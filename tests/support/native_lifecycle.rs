//! Shared disposable server and SQLite exercises. The caller owns provisioning.
use laravel::{Application, Result, config::Env, db::Connection, testing::MakesConsoleRequests};
use rust_tenancy_lab::{durable::console::FleetConsole, provider::TenancyConsoleProvider};

laravel::db::migrations!(pub fn files = "tests/fixtures/tenant");

#[cfg(any(feature = "postgres", feature = "mysql"))]
laravel::db::migrations!(fn interrupted = "tests/fixtures/tenant_failure");

fn application(service: FleetConsole) -> Application {
    Application::configure()
        .replace_env(Env::default())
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
    let app = application(service);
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
        "tenancy:migrate",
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
    Ok(())
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
pub async fn exercise_server(
    issuer: &rust_tenancy_lab::Authority,
    registry: &rust_tenancy_lab::persistent_registry::SqliteRegistry,
    service: impl Fn(laravel::db::Migrations) -> Result<FleetConsole>,
    connect: impl Fn(&str) -> Result<Connection>,
) -> Result<()> {
    use rust_tenancy_lab::{TenantId, persistent_registry::DatabaseOutcome, run_central};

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
    let app = application(service(migrations)?);
    let a: TenantId = "a".parse()?;
    let receipts = async || {
        run_central(issuer.grant_central()?, registry.database_events(&a)).await?
    };
    app.command("tenancy:migrate --tenant a").await.assert_failed();
    let events = receipts().await?;
    assert_eq!(events.last().unwrap().outcome, DatabaseOutcome::Unconfirmed);
    app.command("tenancy:migrate --tenant a").await.assert_failed();
    assert_eq!(receipts().await?, events);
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
