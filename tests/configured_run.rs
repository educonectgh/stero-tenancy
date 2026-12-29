#![cfg(feature = "sqlite")]

use laravel::{
    Application,
    config::{
        Env, Section,
        database::{ConnectionConfig, Database, SqliteOptions},
    },
    console::{Console, clap},
    container::Inject,
    db::DatabaseManager,
    testing::MakesConsoleRequests,
};
use rust_tenancy_lab::{
    Authority, ScopeError, current_tenant,
    database::TenantConnection,
    provider::{ConfiguredTenantConnection, RunPermission, Tenancy, TenancyConsoleProvider},
    run_central,
};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(laravel::db::FromRow)]
struct Record {
    marker: String,
}

#[derive(clap::Parser)]
#[command(name = "school:report")]
struct Report {
    #[arg(long)]
    label: String,
}

#[laravel::console::command]
impl Report {
    async fn handle(
        self,
        db: Inject<ConfiguredTenantConnection>,
        calls: Section<AtomicUsize>,
        console: &mut Console,
    ) -> laravel::Result<u8> {
        calls.fetch_add(1, Ordering::SeqCst);
        let row = db.find::<Record>("records", 1).await?.unwrap();
        console.line(format!(
            "{} {} {}",
            self.label,
            current_tenant()?.as_str(),
            row.marker
        ));
        Ok(if self.label == "fail" { 7 } else { 0 })
    }
}

fn host(config: Tenancy) -> Application {
    Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::default());
        })
        .with_config(move |app, _| {
            app.set(config);
            app.set(AtomicUsize::new(0));
        })
        .create()
}

fn calls(app: &Application) -> usize {
    app.config().section::<AtomicUsize>().load(Ordering::SeqCst)
}

const RUN: &str = "tenancy:run --tenant a -- school:report --label 'Morning report'";

fn allow(uid: u32, tenant: &str, label: &str) -> RunPermission {
    RunPermission::new::<Report>(uid, tenant, &["--label", label])
}

async fn fixture(root: &Path) -> laravel::Result<Tenancy> {
    let seed = DatabaseManager::new(&Database::default(), root);
    let mut tenants = Vec::new();
    for (id, marker) in [("a", "alpha"), ("b", "beta")] {
        let path = root.join(format!("{id}.sqlite"));
        let options = SqliteOptions::new().filename(&path).create_if_missing(true);
        seed.add_connection(id, ConnectionConfig::sqlite(options));
        let db = seed.connection(id)?;
        db.query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
            .statement()
            .await?;
        db.query("INSERT INTO records VALUES (1, ?)")
            .bind(marker)
            .statement()
            .await?;
        db.close().await;
        tenants.push((id.to_owned(), path));
    }
    Ok(Tenancy {
        tenants,
        permissions: vec![allow(
            rustix::process::getuid().as_raw(),
            "a",
            "Morning report",
        )],
    })
}

#[tokio::test]
async fn provider_and_config_admit_only_the_exact_operator_tenant_and_argv() -> laravel::Result<()>
{
    let root = tempfile::tempdir()?;
    let config = fixture(root.path()).await?;
    let a = &config.tenants[0].1;
    let b = &config.tenants[1].1;
    let before = (fs::read(a)?, fs::read(b)?);
    let app = host(config.clone());
    app.command("list")
        .await
        .assert_successful()
        .assert_output_contains("tenancy:run");
    assert_eq!(calls(&app), 0);
    for invalid in [
        "tenancy:run --tenant b -- school:report --label 'Morning report'",
        "tenancy:run --tenant unknown -- school:report --label 'Morning report'",
        "tenancy:run --tenant a -- school:report --label other",
        "tenancy:run --tenant a -- school:report --label 'Morning report' --extra",
        "tenancy:run --tenant a -- tenancy:install",
        "tenancy:run --tenant a --tenant b -- school:report --label 'Morning report'",
        "tenancy:run -- school:report --label 'Morning report'",
    ] {
        app.command(invalid).await.assert_failed();
    }
    run_central(Authority::new().grant_central()?, async {
        app.command(RUN).await.assert_failed();
    })
    .await?;
    assert_eq!(calls(&app), 0);
    let output = app.command(RUN).await;
    output.assert_successful();
    assert_eq!(output.output().trim(), "Morning report a alpha");
    assert_eq!(calls(&app), 1);
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    app.scope(async || {
        assert!(
            laravel::resolve::<ConfiguredTenantConnection>()
                .await
                .is_err()
        );
    })
    .await;
    assert_eq!(before, (fs::read(a)?, fs::read(b)?));
    Ok(())
}

#[tokio::test]
async fn configured_report_coexists_with_a_host_connection_binding() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let config = fixture(root.path()).await?;
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::default());
        })
        .with_config(move |app, _| {
            app.set(config);
            app.set(AtomicUsize::new(0));
        })
        .with_services(|services| {
            services.bind(|_| async {
                Err::<TenantConnection, _>(std::io::Error::other("host connection binding").into())
            });
        })
        .create();

    app.command(RUN)
        .await
        .assert_successful()
        .assert_output_contains("a alpha");
    app.scope(async || {
        let Err(error) = laravel::resolve::<TenantConnection>().await else {
            panic!("the host connection binding should return its error");
        };
        assert!(error.to_string().contains("host connection binding"));
    })
    .await;
    Ok(())
}

#[tokio::test]
async fn reused_host_rebinds_the_connection_and_preserves_exit_status() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let mut config = fixture(root.path()).await?;
    config
        .permissions
        .push(allow(rustix::process::getuid().as_raw(), "b", "fail"));
    let app = host(config);
    app.command(RUN)
        .await
        .assert_successful()
        .assert_output_contains("a alpha");
    app.command("tenancy:run --tenant b -- school:report --label fail")
        .await
        .assert_exit_code(7)
        .assert_output_contains("b beta");
    app.command(RUN)
        .await
        .assert_successful()
        .assert_output_contains("a alpha");
    assert_eq!(calls(&app), 3);
    Ok(())
}

#[tokio::test]
async fn invalid_config_and_unavailable_storage_never_reach_the_handler() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let config = fixture(root.path()).await?;
    let uid = rustix::process::getuid().as_raw();
    let mut denied = config.clone();
    denied.permissions = vec![allow(uid.wrapping_add(1), "a", "Morning report")];
    let mut unknown = config.clone();
    unknown.permissions.push(allow(uid, "unknown", "fail"));
    let mut duplicate = config.clone();
    duplicate.tenants[1].0 = "a".to_owned();
    let mut alias = config.clone();
    alias.tenants[1].1 = root.path().join("alias.sqlite");
    fs::hard_link(&alias.tenants[0].1, &alias.tenants[1].1)?;
    let mut missing = config.clone();
    let absent = root.path().join("missing.sqlite");
    missing.tenants[0].1 = absent.clone();
    let mut corrupt = config.clone();
    corrupt.tenants[0].1 = root.path().join("corrupt.sqlite");
    fs::write(&corrupt.tenants[0].1, b"invalid database contents")?;
    for invalid in [denied, unknown, duplicate, alias, missing, corrupt] {
        let app = host(invalid);
        app.command("list").await.assert_successful();
        app.command(RUN).await.assert_failed();
        assert_eq!(calls(&app), 0);
    }
    assert!(!absent.exists());

    let app = host(config.clone());
    app.command(RUN).await.assert_successful();
    fs::rename(&config.tenants[1].1, &config.tenants[0].1)?;
    app.command(RUN).await.assert_failed();
    assert_eq!(calls(&app), 1);
    Ok(())
}
