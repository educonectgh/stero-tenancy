use std::sync::Arc;

use laravel::{
    config::database::{ConnectionConfig, Database, PostgresOptions, SslMode},
    db::{self, Connection, DatabaseManager},
};
use rust_tenancy_lab::{
    Authority, ScopeError, TenantId,
    database::SharedPostgresDatabases,
    durable::{DurableAuthority, DurableTenantGrant, run_durable_tenant},
    persistent_registry::{DrainStatus, SqliteRegistry, TenantMetadata},
    run_central,
};
use tokio::sync::oneshot;

#[derive(db::FromRow)]
struct Record {
    marker: String,
}

fn native(options: PostgresOptions) -> laravel::Result<Connection> {
    let manager = DatabaseManager::new(&Database::default(), ".");
    let mut config = ConnectionConfig::postgres(options);
    config.max_connections = 1;
    manager.add_connection("inspect", config);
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

async fn set_marker(connection: &Connection) -> laravel::Result<()> {
    connection
        .query("SET LOCAL tenancy.tenant_role = 'shared_a_user'")
        .statement()
        .await?;
    Ok(())
}

async fn count(connection: &Connection) -> laravel::Result<Option<i64>> {
    connection
        .query("SELECT count(*) FROM public.shared_records")
        .scalar::<i64>()
        .await
}

async fn raw_rls(a: &Connection) -> laravel::Result<()> {
    let pid = a
        .query("SELECT pg_backend_pid()::bigint")
        .scalar::<i64>()
        .await?;
    assert_eq!(count(a).await?, Some(0));
    a.transaction(async |_| {
        set_marker(a).await?;
        assert_eq!(count(a).await?, Some(1));
        assert_eq!(
            a.query("SELECT marker FROM public.shared_records")
                .scalar::<String>()
                .await?
                .as_deref(),
            Some("A")
        );
        assert_eq!(
            a.query("SELECT count(*) FROM public.missing_policy")
                .scalar::<i64>()
                .await?,
            Some(0)
        );
        assert_eq!(
            a.query("UPDATE public.shared_records SET marker = 'bad' WHERE tenant_role = 'shared_b_user' RETURNING id")
                .scalar::<i64>()
                .await?,
            None
        );
        assert_eq!(
            a.query("DELETE FROM public.shared_records WHERE tenant_role = 'shared_b_user' RETURNING id")
                .scalar::<i64>()
                .await?,
            None
        );
        a.query("INSERT INTO public.shared_records VALUES ('shared_a_user', 2, 'own')")
            .statement()
            .await?;
        a.query("UPDATE public.shared_records SET marker = 'changed' WHERE id = 2")
            .statement()
            .await?;
        assert_eq!(
            a.query("DELETE FROM public.shared_records WHERE id = 2 RETURNING marker")
                .scalar::<String>()
                .await?
                .as_deref(),
            Some("changed")
        );
        Ok(())
    })
    .await?;
    assert_eq!(count(a).await?, Some(0));
    assert_eq!(
        a.query("SELECT pg_backend_pid()::bigint")
            .scalar::<i64>()
            .await?,
        pid
    );

    a.transaction(async |_| {
        a.query("SET LOCAL tenancy.tenant_role = 'shared_b_user'")
            .statement()
            .await?;
        assert_eq!(count(a).await?, Some(0));
        Ok(())
    })
    .await?;
    for sql in [
        "INSERT INTO public.shared_records VALUES ('shared_b_user', 3, 'bad')",
        "UPDATE public.shared_records SET tenant_role = 'shared_b_user' WHERE id = 1",
    ] {
        assert!(
            a.transaction(async |_| {
                set_marker(a).await?;
                a.query(sql).statement().await?;
                Ok(())
            })
            .await
            .is_err()
        );
        assert_eq!(count(a).await?, Some(0));
    }
    assert!(
        a.query("INSERT INTO public.shared_records VALUES ('shared_a_user', 4, 'no scope')")
            .statement()
            .await
            .is_err()
    );
    for sql in [
        "SET ROLE shared_b_user",
        "SET SESSION AUTHORIZATION shared_b_user",
        "TRUNCATE public.shared_records",
    ] {
        assert!(a.query(sql).statement().await.is_err());
    }
    assert_eq!(count(a).await?, Some(0));
    Ok(())
}

#[tokio::test]
async fn shared_rows_use_bound_roles_and_durable_scope() -> laravel::Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(90), exercise()).await?
}

async fn exercise() -> laravel::Result<()> {
    let port = std::env::var("TENANCY_POSTGRES_PORT")?.parse()?;
    let a: TenantId = "school-a".parse()?;
    // Equal display payloads must not collide across canonical key kinds.
    let b = TenantId::custom("external", "school-a")?;
    let a_options = PostgresOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("shared_a_user")
        .password("shared-fixture-a")
        .database("tenancy_shared")
        .ssl_mode(SslMode::Disable);
    let b_options = a_options
        .clone()
        .username("shared_b_user")
        .password("shared-fixture-b");
    let inspector_a = native(a_options.clone())?;
    let inspector_b = native(b_options.clone())?;
    raw_rls(&inspector_a).await?;

    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    issuer.activate(&a)?;
    issuer.activate(&b)?;
    let (registry, catalog) = run_central(issuer.grant_central()?, async {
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
        for invalid in [a_options.clone(), b_options.clone().database("tenancy_a")] {
            assert!(
                SharedPostgresDatabases::new(
                    registry.clone(),
                    [
                        (a.clone(), "a".into(), a_options.clone()),
                        (b.clone(), "b".into(), invalid),
                    ],
                    ["shared_records".into()],
                )
                .await
                .is_err()
            );
        }
        let catalog = SharedPostgresDatabases::new(
            registry.clone(),
            [
                (a.clone(), "a".into(), a_options.clone()),
                (b.clone(), "b".into(), b_options.clone()),
            ],
            [
                "shared_records".into(),
                "missing_policy".into(),
                "missing_rls".into(),
            ],
        )
        .await?;
        assert!(catalog.current().is_err());
        Ok::<_, laravel::Error>((registry, Arc::new(catalog)))
    })
    .await??;
    let durable = DurableAuthority::new(issuer.clone(), registry.clone())?;
    assert!(catalog.current().is_err());

    let update = async |tenant: &TenantId, other: &str, initial: &str, value: &str| {
        run_durable_tenant(grant(&issuer, &durable, tenant).await?, async {
            assert!(catalog.connection(other).is_err());
            let connection = catalog.current()?;
            assert!(connection.find::<Record>("not_declared", 1).await.is_err());
            assert_eq!(
                connection
                    .find::<Record>("shared_records", 1)
                    .await?
                    .unwrap()
                    .marker,
                initial
            );
            assert!(
                connection
                    .find::<Record>("shared_records", 3)
                    .await?
                    .is_none()
            );
            assert!(
                connection
                    .update_text("shared_records", 1, "tenant_role", "other")
                    .await
                    .is_err()
            );
            assert_eq!(
                connection
                    .update_text("shared_records", 1, "marker", value)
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
    assert!(handle_a.find::<Record>("shared_records", 1).await.is_err());
    run_durable_tenant(grant(&issuer, &durable, &b).await?, async {
        assert!(handle_a.find::<Record>("shared_records", 1).await.is_err());
        assert!(handle_b.find::<Record>("shared_records", 1).await.is_err());
        let handle_b = catalog.current()?;
        assert_eq!(
            handle_b
                .find::<Record>("shared_records", 1)
                .await?
                .unwrap()
                .marker,
            "B-updated"
        );
        Ok(())
    })
    .await?;
    run_durable_tenant(grant(&issuer, &durable, &a).await?, async {
        let handle_a = catalog.current()?;
        assert!(
            handle_a
                .find::<Record>("missing_policy", 1)
                .await?
                .is_none()
        );
        Ok(())
    })
    .await?;

    let (entered, pending) = oneshot::channel();
    let task_catalog = catalog.clone();
    let task = tokio::spawn(run_durable_tenant(
        grant(&issuer, &durable, &a).await?,
        async move {
            task_catalog
                .current()?
                .transaction(async |connection| {
                    connection
                        .update_text("shared_records", 1, "marker", "uncommitted")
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
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    inspector_a
        .transaction(async |_| {
            set_marker(&inspector_a).await?;
            assert_eq!(
                inspector_a
                    .query("SELECT marker FROM public.shared_records WHERE id = 1 FOR UPDATE")
                    .scalar::<String>()
                    .await?
                    .as_deref(),
                Some("A-updated")
            );
            Ok(())
        })
        .await?;
    assert_eq!(count(&inspector_a).await?, Some(0));
    inspector_b
        .transaction(async |_| {
            inspector_b
                .query("SET LOCAL tenancy.tenant_role = 'shared_b_user'")
                .statement()
                .await?;
            assert_eq!(
                inspector_b
                    .query("SELECT marker FROM public.shared_records WHERE id = 1")
                    .scalar::<String>()
                    .await?
                    .as_deref(),
                Some("B-updated")
            );
            Ok(())
        })
        .await?;
    assert_eq!(count(&inspector_b).await?, Some(0));
    // This expected error quarantines an uncertain operation; keep it last.
    let denied = run_durable_tenant(grant(&issuer, &durable, &b).await?, async {
        catalog.current()?.find::<Record>("missing_rls", 1).await
    })
    .await;
    assert_eq!(
        denied
            .err()
            .expect("unprotected table must be denied")
            .downcast_ref::<ScopeError>(),
        Some(&ScopeError::Conflict)
    );
    Ok(())
}
