//! Subprocess host for the disposable PostgreSQL fleet fixture.
use laravel::{
    Application, Result,
    config::{
        Env,
        database::{PostgresOptions, SslMode},
    },
};
use rust_tenancy_lab::{
    Authority,
    durable::{DurableAuthority, console::FleetConsole},
    persistent_registry::SqliteRegistry,
    provider::TenancyConsoleProvider,
    run_central,
};
use std::{path::PathBuf, process::ExitCode, sync::Arc};

#[allow(dead_code)]
mod fleet_lifecycle;

fn main() -> ExitCode {
    if std::env::var_os("TENANCY_FLEET_FIXTURE_REGISTRY").is_none() {
        return ExitCode::FAILURE;
    }
    Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::default());
        })
        .with_services(|services| {
            services.singleton(|_| service());
        })
        .run()
}

async fn service() -> Result<FleetConsole> {
    let path = PathBuf::from(std::env::var("TENANCY_FLEET_FIXTURE_REGISTRY")?);
    let options = PostgresOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_POSTGRES_PORT")?.parse()?)
        .username("postgres")
        .password("fixture-admin")
        .database("fleet55_central")
        .ssl_mode(SslMode::Disable);
    let issuer = Authority::new();
    run_central(issuer.grant_central()?, async {
        let registry = Arc::new(SqliteRegistry::open_sqlite(&issuer.verifier(), path).await?);
        let provisioner = Arc::new(fleet_lifecycle::postgres_provisioner(
            registry.clone(),
            options,
        )?);
        let (migrations, seeders) = fleet_lifecycle::manifests();
        FleetConsole::new(
            DurableAuthority::new(issuer.clone(), registry)?,
            Arc::new(fleet_lifecycle::Admin),
        )
        .with_postgres_lifecycle(provisioner, migrations, seeders)
    })
    .await?
}
