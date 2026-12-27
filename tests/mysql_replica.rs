use std::{sync::Arc, time::Duration};

use laravel::{
    config::database::{MySqlOptions, SslMode},
    db,
};
use rust_tenancy_lab::{
    Authority, TenantId,
    database::{MySqlFlavor, ReadEndpoint, ServerPoolLimits, TenantDatabases},
    durable::{DurableAuthority, run_durable_tenant},
    persistent_registry::{SqliteRegistry, TenantMetadata},
    run_central,
};

#[derive(db::FromRow)]
struct Marker {
    marker: String,
}

#[tokio::test]
async fn replica_reads_keep_tenant_identity_and_writer_transactions_are_consistent()
-> laravel::Result<()> {
    let flavor = match std::env::var("TENANCY_MYSQL_FLAVOR")?.as_str() {
        "mysql" => MySqlFlavor::MySql,
        "mariadb" => MySqlFlavor::MariaDb,
        _ => return Err(std::io::Error::other("invalid replica fixture dialect").into()),
    };
    let writer = std::env::var("TENANCY_MYSQL_PORT")?.parse()?;
    let reader = std::env::var("TENANCY_MYSQL_REPLICA_PORT")?.parse()?;
    tokio::time::timeout(Duration::from_secs(30), exercise(flavor, writer, reader)).await?
}

async fn exercise(flavor: MySqlFlavor, writer: u16, reader: u16) -> laravel::Result<()> {
    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    let a = "school-a".parse::<TenantId>()?;
    let b = "school-b".parse::<TenantId>()?;
    for tenant in [&a, &b] {
        issuer.activate(tenant)?;
    }
    let endpoint = MySqlOptions::new()
        .host("127.0.0.1")
        .port(writer)
        .ssl_mode(SslMode::Disable);
    let bindings = [
        (
            a.clone(),
            "a".into(),
            endpoint
                .clone()
                .database("replica_tenant_a")
                .username("replica_a")
                .password("fixture-replica-a"),
        ),
        (
            b.clone(),
            "b".into(),
            endpoint
                .database("replica_tenant_b")
                .username("replica_b")
                .password("fixture-replica-b"),
        ),
    ];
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
        let limits = ServerPoolLimits::new(
            1.try_into()?,
            4.try_into()?,
            Duration::from_secs(2),
            Duration::from_secs(1),
        )?;
        let catalog = TenantDatabases::mysql_durable_with_reader(
            registry.clone(),
            flavor,
            bindings,
            ReadEndpoint::new("127.0.0.1", reader)?,
            limits,
        )
        .await?;
        Ok::<_, laravel::Error>((registry, catalog))
    })
    .await??;
    let durable = DurableAuthority::new(issuer.clone(), registry)?;
    let a_grant = run_central(issuer.grant_central()?, async {
        Ok::<_, laravel::Error>(durable.authorize(durable.observe(&a).await?)?)
    })
    .await??;
    let b_grant = run_central(issuer.grant_central()?, async {
        Ok::<_, laravel::Error>(durable.authorize(durable.observe(&b).await?)?)
    })
    .await??;
    run_durable_tenant(a_grant, async {
        assert!(catalog.connection("b").is_err());
        let conn = catalog.current()?;
        assert_eq!(
            conn.find::<Marker>("routing", 1).await?.unwrap().marker,
            "reader"
        );
        assert_eq!(
            conn.find::<Marker>("records", 1).await?.unwrap().marker,
            "A"
        );
        conn.transaction(async |conn| {
            assert_eq!(
                conn.find::<Marker>("routing", 1).await?.unwrap().marker,
                "writer"
            );
            assert_eq!(
                conn.update_text("records", 1, "marker", "A-updated")
                    .await?,
                1
            );
            Ok(())
        })
        .await?;
        // Observe replay on the physical reader instead of relying on a delay.
        while conn.find::<Marker>("records", 1).await?.unwrap().marker != "A-updated" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    })
    .await?;
    run_durable_tenant(b_grant, async {
        assert!(catalog.connection("a").is_err());
        assert_eq!(
            catalog
                .current()?
                .find::<Marker>("records", 1)
                .await?
                .unwrap()
                .marker,
            "B"
        );
        Ok(())
    })
    .await
}
