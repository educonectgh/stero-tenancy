use std::{net::TcpListener, sync::Arc, time::Duration};

use laravel::{
    config::database::{PostgresOptions, SslMode},
    db,
};
use rust_tenancy_lab::{
    Authority, TenantId,
    database::{ReadEndpoint, ServerPoolLimits, TenantDatabases},
    durable::{DurableAuthority, DurableTenantGrant, run_durable_tenant},
    persistent_registry::{SqliteRegistry, TenantMetadata},
    run_central,
};
use tokio::sync::oneshot;

#[derive(db::FromRow)]
struct Route {
    standby: bool,
}

#[derive(db::FromRow)]
struct Record {
    marker: String,
}

#[tokio::test]
async fn physical_standby_routes_owned_reads_and_holds_a_bounded_stream_lease()
-> laravel::Result<()> {
    let writer = std::env::var("TENANCY_POSTGRES_PORT")?.parse()?;
    let reader = std::env::var("TENANCY_POSTGRES_STANDBY_PORT")?.parse()?;
    tokio::time::timeout(Duration::from_secs(30), exercise(writer, reader)).await?
}

async fn exercise(writer: u16, reader: u16) -> laravel::Result<()> {
    let dir = tempfile::tempdir()?;
    let issuer = Authority::new();
    let a = "school-a".parse::<TenantId>()?;
    let b = "school-b".parse::<TenantId>()?;
    issuer.activate(&a)?;
    issuer.activate(&b)?;

    let primary = PostgresOptions::new()
        .host("127.0.0.1")
        .port(writer)
        .ssl_mode(SslMode::Disable);
    let bindings = [
        (
            a.clone(),
            "a".into(),
            primary
                .clone()
                .database("replica_tenant_a")
                .username("replica_a")
                .password("fixture-replica-a"),
        ),
        (
            b.clone(),
            "b".into(),
            primary
                .database("replica_tenant_b")
                .username("replica_b")
                .password("fixture-replica-b"),
        ),
    ];
    let offline = TcpListener::bind(("127.0.0.1", 0))?;
    let reader = ReadEndpoint::new("127.0.0.1", reader)?;
    let limits = |total: u32| -> laravel::Result<ServerPoolLimits> {
        ServerPoolLimits::new(
            1.try_into()?,
            total.try_into()?,
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
    };
    let (registry, catalog, unavailable) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(&issuer.verifier(), dir.path().join("replica.sqlite"))
                .await?,
        );
        for owner in [&a, &b] {
            registry.create(owner, &TenantMetadata::default()).await?;
        }
        assert!(
            TenantDatabases::postgres_durable_with_reader(
                registry.clone(),
                bindings.clone(),
                reader.clone(),
                limits(3)?
            )
            .await
            .is_err()
        );
        assert!(
            TenantDatabases::postgres_durable_with_reader(
                registry.clone(),
                bindings.clone(),
                ReadEndpoint::new("127.0.0.1", writer)?,
                limits(4)?
            )
            .await
            .is_err()
        );
        assert!(
            TenantDatabases::postgres_durable_with_reader(
                registry.clone(),
                bindings.clone(),
                reader.clone(),
                limits(4)?.with_server_limit(1.try_into()?)?
            )
            .await
            .is_err()
        );
        let catalog = TenantDatabases::postgres_durable_with_reader(
            registry.clone(),
            bindings.clone(),
            reader,
            limits(4)?,
        )
        .await?;
        let failed = TenantDatabases::postgres_durable_with_reader(
            registry.clone(),
            bindings,
            ReadEndpoint::new("127.0.0.1", offline.local_addr()?.port())?,
            limits(4)?,
        )
        .await?;
        Ok::<_, laravel::Error>((registry, catalog, failed))
    })
    .await??;
    let durable = DurableAuthority::new(issuer.clone(), registry.clone())?;
    let grant = async |id: &TenantId| -> laravel::Result<DurableTenantGrant> {
        run_central(issuer.grant_central()?, async {
            Ok(durable.authorize(durable.observe(id).await?)?)
        })
        .await?
    };

    for (tenant, other, expected) in [(&a, "b", "A"), (&b, "a", "B")] {
        run_durable_tenant(grant(tenant).await?, async {
            assert!(catalog.connection(other).is_err());
            let conn = catalog.current()?;
            assert!(conn.find::<Route>("routing", 1).await?.unwrap().standby);
            assert_eq!(
                conn.find::<Record>("records", 1).await?.unwrap().marker,
                expected
            );
            conn.transaction(async |conn| {
                assert!(!conn.find::<Route>("routing", 1).await?.unwrap().standby);
                let new = format!("{expected}-written");
                assert_eq!(conn.update_text("records", 1, "marker", &new).await?, 1);
                assert_eq!(
                    conn.find::<Record>("records", 1).await?.unwrap().marker,
                    new
                );
                Ok(())
            })
            .await
        })
        .await?;
    }
    run_durable_tenant(grant(&b).await?, async {
        assert!(
            unavailable
                .current()?
                .find::<Route>("routing", 1)
                .await
                .is_err()
        );
        assert!(
            catalog
                .current()?
                .find::<Route>("routing", 1)
                .await?
                .unwrap()
                .standby
        );
        Ok(())
    })
    .await?;

    let (started, checked_out) = oneshot::channel();
    let (resume, waiting) = oneshot::channel();
    let first = grant(&a).await?;
    let second = grant(&a).await?;
    let (stream, pressure) = tokio::join!(
        run_durable_tenant(first, async {
            let conn = catalog.current()?;
            let mut handshake = Some((started, waiting));
            conn.visit::<Route, _, _>("routing", move |row| {
                let (started, waiting) = handshake.take().unwrap();
                async move {
                    assert!(row.standby);
                    started.send(()).unwrap();
                    waiting.await?;
                    Ok(())
                }
            })
            .await
        }),
        async {
            checked_out.await?;
            let count = run_central(issuer.grant_central()?, registry.drain_status(&a)).await??;
            assert_eq!(count.operations, 1);
            run_durable_tenant(second, async {
                let saturated = catalog
                    .current()?
                    .find::<Route>("routing", 1)
                    .await
                    .err()
                    .unwrap();
                assert!(matches!(
                    saturated.downcast_ref(),
                    Some(db::DatabaseError::PoolTimedOut)
                ));
                Ok(())
            })
            .await?;
            resume.send(()).unwrap();
            Ok::<_, laravel::Error>(())
        }
    );
    stream?;
    pressure?;
    Ok(())
}

#[tokio::test]
async fn separate_writer_endpoints_reserve_capacity_per_server() -> laravel::Result<()> {
    use laravel::config::database::{ConnectionConfig, Database};

    let first = std::env::var("TENANCY_POSTGRES_PORT")?.parse()?;
    let second = std::env::var("TENANCY_POSTGRES_OTHER_PORT")?.parse()?;
    let dir = tempfile::tempdir()?;
    let issuer = Authority::new();
    let a = "school-a".parse::<TenantId>()?;
    let b = "school-b".parse::<TenantId>()?;
    for tenant in [&a, &b] {
        issuer.activate(tenant)?;
    }
    let a_config = PostgresOptions::new()
        .host("127.0.0.1")
        .port(first)
        .ssl_mode(SslMode::Disable)
        .database("spread_tenant_a")
        .username("spread_a")
        .password("fixture-spread-a");
    let b_config = a_config
        .clone()
        .port(second)
        .database("spread_tenant_b")
        .username("spread_b")
        .password("fixture-spread-b");
    let (registry, catalog) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(&issuer.verifier(), dir.path().join("spread.sqlite"))
                .await?,
        );
        for tenant in [&a, &b] {
            registry.create(tenant, &TenantMetadata::default()).await?;
        }
        let limits = ServerPoolLimits::new(
            1.try_into()?,
            2.try_into()?,
            Duration::from_secs(1),
            Duration::from_secs(5),
        )?
        .with_server_limit(1.try_into()?)?;
        let shared_port = [
            (a.clone(), "a".into(), a_config.clone()),
            (b.clone(), "b".into(), b_config.clone().port(first)),
        ];
        assert!(
            TenantDatabases::postgres_durable_with_limits(registry.clone(), shared_port, limits)
                .await
                .is_err()
        );
        let bindings = [
            (a.clone(), "a".into(), a_config.clone()),
            (b.clone(), "b".into(), b_config.clone()),
        ];
        let catalog =
            TenantDatabases::postgres_durable_with_limits(registry.clone(), bindings, limits)
                .await?;
        Ok::<_, laravel::Error>((registry, catalog))
    })
    .await??;
    let durable = DurableAuthority::new(issuer.clone(), registry)?;
    for (tenant, expected, opposite_endpoint) in [
        (&a, "A", a_config.port(second)),
        (&b, "B", b_config.port(first)),
    ] {
        let grant = run_central(issuer.grant_central()?, async {
            Ok::<_, laravel::Error>(durable.authorize(durable.observe(tenant).await?)?)
        })
        .await??;
        run_durable_tenant(grant, async {
            let conn = catalog.current()?;
            assert_eq!(
                conn.find::<Record>("records", 1).await?.unwrap().marker,
                expected
            );
            assert_eq!(
                conn.update_text("records", 1, "marker", tenant.as_str())
                    .await?,
                1
            );
            assert_eq!(
                conn.find::<Record>("records", 1).await?.unwrap().marker,
                tenant.as_str()
            );
            Ok(())
        })
        .await?;
        let inspector = db::DatabaseManager::new(&Database::default(), ".")
            .connect(ConnectionConfig::postgres(opposite_endpoint))?;
        assert_eq!(
            inspector
                .query("SELECT marker FROM records WHERE id = 1")
                .scalar::<String>()
                .await?
                .as_deref(),
            Some(expected)
        );
        inspector.close().await;
    }
    Ok(())
}
