use std::{sync::Arc, time::Duration};

use laravel::{
    config::database::{ConnectionConfig, Database, PostgresOptions, SslMode},
    db::{self, DatabaseManager},
};
use rust_tenancy_lab::{
    Authority, TenantId,
    database::TenantDatabases,
    durable::{DurableAuthority, run_durable_tenant},
    persistent_registry::{SqliteRegistry, TenantMetadata},
    run_central,
};

#[derive(db::FromRow)]
struct Record {
    marker: String,
}

#[tokio::test]
async fn verified_tls_and_generation_rotation_reject_wrong_hosts_and_old_credentials()
-> laravel::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), exercise()).await?
}

async fn exercise() -> laravel::Result<()> {
    let issuer = Authority::new();
    let a = "school-a".parse::<TenantId>()?;
    let b = "school-b".parse::<TenantId>()?;
    for tenant in [&a, &b] {
        issuer.activate(tenant)?;
    }
    let endpoint = PostgresOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_POSTGRES_PORT")?.parse()?)
        .ssl_mode(SslMode::VerifyFull)
        .ssl_root_cert(
            std::env::var_os("TENANCY_POSTGRES_CA")
                .ok_or_else(|| std::io::Error::other("fixture CA is missing"))?,
        );
    let a_options = endpoint
        .clone()
        .database("tls_tenant_a")
        .username("tls_a")
        .password("fixture-tls-a");
    let b_options = endpoint
        .clone()
        .host("localhost")
        .database("tls_tenant_b")
        .username("tls_b")
        .password("fixture-tls-b");
    let dir = tempfile::tempdir()?;
    let (registry, catalog) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(&issuer.verifier(), dir.path().join("tls.sqlite"))
                .await?,
        );
        for tenant in [&a, &b] {
            registry.create(tenant, &TenantMetadata::default()).await?;
        }
        assert!(
            TenantDatabases::postgres_durable(
                registry.clone(),
                [(
                    a.clone(),
                    "a".into(),
                    a_options.clone().host("postgres://127.0.0.1")
                )]
            )
            .await
            .is_err()
        );
        let catalog = TenantDatabases::postgres_durable(
            registry.clone(),
            [(a.clone(), "a".into(), a_options.clone())],
        )
        .await?;
        Ok::<_, laravel::Error>((registry, catalog))
    })
    .await??;
    let durable = DurableAuthority::new(issuer.clone(), registry.clone())?;
    let grant = async |id: &TenantId| {
        run_central(issuer.grant_central()?, async {
            Ok::<_, laravel::Error>(durable.authorize(durable.observe(id).await?)?)
        })
        .await?
    };
    let retained = run_durable_tenant(grant(&a).await?, async {
        let conn = catalog.current()?;
        assert_eq!(
            conn.find::<Record>("records", 1).await?.unwrap().marker,
            "tls-A"
        );
        Ok(conn)
    })
    .await?;

    let manager = DatabaseManager::new(&Database::default(), ".");
    let admin = manager.connect(ConnectionConfig::postgres(
        endpoint
            .database("postgres")
            .username("postgres")
            .password("fixture-admin"),
    ))?;
    let (replacement, old_password, wrong_host) = run_central(issuer.grant_central()?, async {
        admin
            .query("ALTER ROLE tls_a PASSWORD 'fixture-tls-a-rotated'")
            .unprepared()
            .await?;
        registry
            .rotate(registry.get(&a).await?.unwrap().revision())
            .await?;
        let replacement = TenantDatabases::postgres_durable(
            registry.clone(),
            [(
                a.clone(),
                "a".into(),
                a_options.clone().password("fixture-tls-a-rotated"),
            )],
        )
        .await?;
        let old_password = TenantDatabases::postgres_durable(
            registry.clone(),
            [(a.clone(), "a".into(), a_options)],
        )
        .await?;
        let wrong_host = TenantDatabases::postgres_durable(
            registry.clone(),
            [(b.clone(), "b".into(), b_options)],
        )
        .await?;
        Ok::<_, laravel::Error>((replacement, old_password, wrong_host))
    })
    .await??;
    run_durable_tenant(grant(&b).await?, async {
        let error = wrong_host
            .current()?
            .find::<Record>("records", 1)
            .await
            .err()
            .unwrap();
        let message = format!("{error:?}");
        assert!(
            message.contains("certificate") || message.contains("TLS"),
            "{message}"
        );
        assert!(!message.contains("fixture-tls-b"));
        Ok(())
    })
    .await?;
    run_durable_tenant(grant(&a).await?, async {
        assert!(retained.find::<Record>("records", 1).await.is_err());
        assert_eq!(
            replacement
                .current()?
                .find::<Record>("records", 1)
                .await?
                .unwrap()
                .marker,
            "tls-A"
        );
        let error = old_password
            .current()?
            .find::<Record>("records", 1)
            .await
            .err()
            .unwrap();
        assert!(!format!("{error:?}").contains("fixture-tls-a"));
        Ok(())
    })
    .await
}
