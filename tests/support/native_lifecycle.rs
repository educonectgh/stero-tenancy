//! Shared disposable server and SQLite exercises. The caller owns provisioning.
use laravel::{Application, Result, config::Env, db::Connection, testing::MakesConsoleRequests};
use std::sync::{Arc, Mutex};
use stero_tenancy::events::{DatabaseMigrated, DatabaseTarget, MigratingDatabase};
use stero_tenancy::{durable::console::FleetConsole, provider::TenancyConsoleProvider};

type Observations = Arc<Mutex<Vec<(bool, String, DatabaseTarget)>>>;

laravel::db::migrations!(pub fn files = "tests/fixtures/tenant");

laravel::db::migrations!(pub fn interrupted = "tests/fixtures/tenant_failure");

pub fn application(service: FleetConsole, log: Observations) -> Application {
    Application::configure()
        .replace_env(Env::default())
        .with_events(move |events, _| {
            use laravel::event::Event;
            let before = log.clone();
            events.listen(move |event: Event<MigratingDatabase>| {
                let before = before.clone();
                async move {
                    before.lock().unwrap().push((
                        false,
                        event.tenant.as_str().into(),
                        event.target,
                    ));
                }
            });
            events.listen_at_dispatch(move |event: Event<DatabaseMigrated>| {
                let log = log.clone();
                async move {
                    log.lock()
                        .unwrap()
                        .push((true, event.tenant.as_str().into(), event.target));
                }
            });
        })
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::default());
        })
        .with_services(move |services| {
            services.instance(service);
        })
        .create()
}

pub async fn exercise(
    service: FleetConsole,
    connect: impl Fn(&str) -> Result<Connection>,
) -> Result<()> {
    let log = Observations::default();
    let app = application(service, log.clone());
    let inspect = async |name: &str, applied: bool| -> Result<()> {
        let db = connect(name)?;
        assert_eq!(db.schema().has_table("classrooms").await?, applied);
        assert_eq!(db.schema().has_table("migrations").await?, applied);
        assert!(!db.schema().has_table("tenancy_lab_maintenance").await?);
        if applied {
            assert_eq!(
                db.query("SELECT migration FROM migrations")
                    .scalar::<String>()
                    .await?
                    .as_deref(),
                Some("0001_create_classrooms")
            );
        }
        db.close().await;
        Ok(())
    };
    app.command("tenancy:list --all")
        .await
        .assert_successful()
        .assert_output_contains("a active")
        .assert_output_contains("b active");
    for invalid in [
        "tenancy:fresh --confirm",
        "tenancy:seed",
        "tenancy:migrate --all --tenant a",
        "tenancy:migrate --tenant a --tenant a",
        "tenancy:migrate --tenant a --tenant missing",
        "tenancy:migrate --central",
        "tenancy:migrate --tenant a --include-pending",
        "tenancy:fresh --tenant a --confirm",
        "tenancy:fleet rollback --tenant a -- --confirm",
    ] {
        app.command(invalid).await.assert_failed();
    }
    app.command("tenancy:migrate --tenant a --preview")
        .await
        .assert_successful()
        .assert_output_contains("a 1 changes");
    inspect("a", false).await?;
    assert!(log.lock().unwrap().is_empty());
    app.command("tenancy:migrate --tenant a")
        .await
        .assert_successful()
        .assert_output_contains("a 1 changes");
    for command in [
        "tenancy:migrate --tenant a",
        "tenancy:fleet migrate --tenant a",
    ] {
        app.command(command)
            .await
            .assert_successful()
            .assert_output_contains("a 0 changes");
    }
    inspect("a", true).await?;
    inspect("b", false).await?;
    inspect("central", false).await?;
    let seen = log.lock().unwrap();
    assert_eq!(seen.len(), 4);
    assert!(seen.iter().all(|(_, id, target)| id == "a"
        && matches!(
            target,
            DatabaseTarget::Registered {
                revision: 1,
                operation_id: Some(_)
            }
        )));
    assert_eq!(seen[1], (true, "a".into(), seen[0].2));
    assert_eq!(seen.iter().filter(|entry| entry.0).count(), 1);
    Ok(())
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
pub async fn exercise_server(
    issuer: &stero_tenancy::Authority,
    registry: &stero_tenancy::persistent_registry::SqliteRegistry,
    service: impl Fn(laravel::db::Migrations) -> Result<FleetConsole>,
    connect: impl Fn(&str) -> Result<Connection>,
) -> Result<()> {
    use stero_tenancy::{TenantId, persistent_registry::DatabaseOutcome, run_central};

    exercise(service(files())?, |id| {
        connect(match id {
            "central" => "fleet55_central",
            "a" => "fleet55_a_db",
            "b" => "fleet55_b_db",
            _ => unreachable!(),
        })
    })
    .await?;
    let mut migrations = files();
    migrations.add(interrupted());
    let log = Observations::default();
    let app = application(service(migrations)?, log.clone());
    let a: TenantId = "a".parse()?;
    let receipts =
        async || run_central(issuer.grant_central()?, registry.database_events(&a)).await?;
    app.command("tenancy:migrate --tenant a")
        .await
        .assert_failed();
    let events = receipts().await?;
    assert_eq!(events.last().unwrap().outcome, DatabaseOutcome::Unconfirmed);
    app.command("tenancy:migrate --tenant a")
        .await
        .assert_failed();
    assert_eq!(receipts().await?, events);
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .map(|row| row.0)
            .collect::<Vec<_>>(),
        [false]
    );
    for name in ["fleet55_a_db", "fleet55_b_db", "fleet55_central"] {
        let db = connect(name)?;
        let selected = name == "fleet55_a_db";
        assert_eq!(db.schema().has_table("interrupted").await?, selected);
        if selected {
            assert_eq!(
                db.query("SELECT COUNT(*) FROM migrations")
                    .scalar::<i64>()
                    .await?,
                Some(1)
            );
            if db.schema().has_table("tenancy_lab_allocation").await? {
                assert_eq!(
                    db.query("SELECT maintenance_pending FROM tenancy_lab_allocation")
                        .scalar::<i64>()
                        .await?,
                    Some(1)
                );
            }
        }
        db.close().await;
    }
    Ok(())
}
