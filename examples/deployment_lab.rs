//! Synthetic loopback deployment probe. See examples/DEPLOYMENT.md.
use laravel::{
    config::{
        database::{PostgresOptions, SslMode},
        redis::{ConnectionConfig, Redis},
    },
    db::FromRow,
    redis::RedisManager,
};
use rust_tenancy_lab::{
    Authority, TenantId,
    database::TenantDatabases,
    durable::{DurableAuthority, run_durable_tenant},
    persistent_registry::{SqliteRegistry, TenantMetadata},
    resources::Store,
    run_central,
};
use std::{num::NonZeroU16, process::ExitCode, sync::Arc, time::Duration};

fn port(name: &str) -> Option<NonZeroU16> {
    std::env::var(name).ok()?.parse().ok()
}

#[tokio::main]
async fn main() -> ExitCode {
    let (Some(postgres), Some(redis)) = (port("TENANCY_POSTGRES_PORT"), port("TENANCY_REDIS_PORT"))
    else {
        eprintln!("Deployment configuration rejected: supply both nonzero loopback ports.");
        return ExitCode::from(2);
    };
    match tokio::time::timeout(Duration::from_secs(20), probe(postgres.get(), redis.get())).await {
        Ok(Ok(())) => {
            println!("Deployment ready: PostgreSQL and Redis preserve tenant isolation.");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!(
                "Deployment readiness failed: inspect the disposable database and Redis services."
            );
            ExitCode::FAILURE
        }
    }
}

#[derive(FromRow)]
struct Record {
    marker: String,
}

async fn probe(postgres_port: u16, redis_port: u16) -> laravel::Result<()> {
    let failed = || std::io::Error::other("deployment isolation check failed");
    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    let a: TenantId = "school-a".parse()?;
    let b: TenantId = "school-b".parse()?;
    for id in [&a, &b] {
        issuer.activate(id)?;
    }
    let mut config = Redis::default();
    config.add_connection(
        "deployment",
        ConnectionConfig::new(format!("redis://127.0.0.1:{redis_port}")),
    );
    let redis = RedisManager::new(&config);
    if redis
        .connection("deployment")?
        .command::<String>("PING")
        .await?
        != "PONG"
    {
        return Err(failed().into());
    }
    let (authority, catalog, store) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                directory.path().join("registry.sqlite"),
            )
            .await?,
        );
        for id in [&a, &b] {
            registry.create(id, &TenantMetadata::default()).await?;
        }
        let options = PostgresOptions::new()
            .host("127.0.0.1")
            .port(postgres_port)
            .ssl_mode(SslMode::Disable);
        let catalog = TenantDatabases::postgres_durable(
            registry.clone(),
            [
                (
                    a.clone(),
                    "a".into(),
                    options
                        .clone()
                        .database("tenancy_a")
                        .username("tenancy_a_user")
                        .password("fixture-a"),
                ),
                (
                    b.clone(),
                    "b".into(),
                    options
                        .database("tenancy_b")
                        .username("tenancy_b_user")
                        .password("fixture-b"),
                ),
            ],
        )
        .await?;
        let store = Store::redis(registry.clone(), &redis, "deployment")?;
        Ok::<_, laravel::Error>((
            DurableAuthority::new(issuer.clone(), registry.clone())?,
            catalog,
            store,
        ))
    })
    .await??;
    let cache = store.cache();
    for (id, other, expected) in [(&a, "b", "A"), (&b, "a", "B"), (&a, "b", "A")] {
        let grant = run_central(issuer.grant_central()?, async {
            Ok::<_, laravel::Error>(authority.authorize(authority.observe(id).await?)?)
        })
        .await??;
        run_durable_tenant(grant, async {
            if catalog.connection(other).is_ok() {
                return Err(failed().into());
            }
            let row = catalog
                .current()?
                .find::<Record>("records", 1)
                .await?
                .ok_or_else(failed)?;
            if row.marker != expected
                || cache
                    .remember("record", &row.marker, Duration::from_secs(60))
                    .await?
                    != expected
            {
                return Err(failed().into());
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}
