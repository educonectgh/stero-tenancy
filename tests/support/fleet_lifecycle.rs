use laravel::{Application, Result, config::Env, db::Connection, testing::MakesConsoleRequests};
use rust_tenancy_lab::{
    Authority, TenantId,
    database::maintenance::{Migration, Seeder},
    durable::console::{CommandOutput, FleetConsole, Operator},
    persistent_registry::{DatabaseOperation, DatabaseOutcome, SqliteRegistry},
    provider::TenancyConsoleProvider,
    run_central,
};
use std::{
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
};

static FAIL_SEED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "postgres")]
pub fn postgres_provisioner(
    registry: std::sync::Arc<SqliteRegistry>,
    options: laravel::config::database::PostgresOptions,
) -> Result<rust_tenancy_lab::database::PostgresProvisioner> {
    use laravel::str::Uuid;
    use rust_tenancy_lab::database::{PostgresProvisioner, ServerAllocation};

    let allocations = [("a", 551), ("b", 552)].map(|(id, token)| ServerAllocation {
        tenant: id.parse().unwrap(),
        database_component: id.into(),
        runtime_role: format!("fleet55_{id}"),
        allocation_id: Uuid::from_u128(token),
    });
    PostgresProvisioner::new(registry, options, "fleet55_", "_db", allocations)
}

pub struct Admin;

impl Operator for Admin {
    fn permit(&self, name: &str, args: &[String], id: Option<&TenantId>) -> bool {
        match (name, id.map(TenantId::as_str)) {
            ("list", _) => args == ["active"],
            ("migrate", Some("a" | "b")) | ("seed", Some("a")) => {
                args.is_empty() || args == ["--preview"]
            }
            ("rollback" | "fresh", Some("a")) => args == ["--preview"] || args == ["--confirm"],
            _ => false,
        }
    }

    fn invoke(
        &self,
        _: String,
        _: Vec<String>,
    ) -> Pin<Box<dyn Future<Output = Result<CommandOutput>> + Send>> {
        panic!("built-in maintenance must not fall through")
    }
}

pub fn manifests() -> (Vec<Migration>, Vec<Seeder>) {
    let migrations = vec![Migration {
        name: "records",
        up: |tx| {
            Box::pin(async move {
                tx.schema()
                    .create("records", |table| {
                        table.big_integer("id").primary();
                        table.string("marker");
                    })
                    .await?;
                tx.query("INSERT INTO records VALUES (1, 'initial')")
                    .statement()
                    .await?;
                Ok(())
            })
        },
        down: |tx| Box::pin(async move { tx.schema().drop("records").await }),
    }];
    let seeders = vec![Seeder {
        name: "sample",
        run: |tx| {
            Box::pin(async move {
                tx.query("INSERT INTO records VALUES (2, 'seeded')")
                    .statement()
                    .await?;
                if FAIL_SEED.swap(false, Ordering::SeqCst) {
                    return Err(std::io::Error::other("synthetic seed failure").into());
                }
                Ok(())
            })
        },
    }];
    (migrations, seeders)
}

#[derive(Debug, PartialEq, Eq)]
struct State {
    marker: Option<String>,
    records: Option<i64>,
    history: Option<i64>,
}

async fn inspect(connection: Connection) -> Result<State> {
    let result = connection
        .transaction(async |tx| {
            let (marker, records) = if tx.schema().has_table("records").await? {
                (
                    tx.query("SELECT marker FROM records WHERE id = 1")
                        .scalar::<String>()
                        .await?,
                    tx.query("SELECT count(*) FROM records")
                        .scalar::<i64>()
                        .await?,
                )
            } else {
                (None, None)
            };
            let history = if tx.schema().has_table("tenancy_lab_maintenance").await? {
                tx.query("SELECT count(*) FROM tenancy_lab_maintenance")
                    .scalar::<i64>()
                    .await?
            } else {
                None
            };
            Ok(State {
                marker,
                records,
                history,
            })
        })
        .await;
    connection.close().await;
    result
}

pub async fn central_fixture(connection: Connection) -> Result<()> {
    connection
        .query("CREATE TABLE records (id BIGINT PRIMARY KEY, marker VARCHAR(100))")
        .statement()
        .await?;
    connection
        .query("INSERT INTO records VALUES (1, 'central')")
        .statement()
        .await?;
    connection.close().await;
    Ok(())
}

pub async fn exercise(
    service: FleetConsole,
    issuer: &Authority,
    registry: &SqliteRegistry,
    connect: impl Fn(&str) -> Result<Connection>,
    transactional_ddl: bool,
) -> Result<()> {
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::default());
        })
        .with_services(move |services| {
            services.instance(service);
        })
        .create();
    let a = "a".parse::<TenantId>()?;
    let b = "b".parse::<TenantId>()?;
    let receipts = async |id: &TenantId| {
        run_central(issuer.grant_central()?, registry.database_events(id)).await?
    };

    let central_before = inspect(connect("fleet55_central")?).await?;
    assert_eq!(central_before.marker.as_deref(), Some("central"));
    assert_eq!(central_before.history, None);
    app.command("tenancy:fleet migrate --all")
        .await
        .assert_successful();
    let before_a = inspect(connect("fleet55_a_db")?).await?;
    let before_b = inspect(connect("fleet55_b_db")?).await?;
    assert_eq!(before_a.records, Some(1));
    assert_eq!(before_a.history, Some(1));
    assert_eq!(before_b, before_a);
    let a_receipts = receipts(&a).await?;
    let b_receipts = receipts(&b).await?;
    for command in [
        "tenancy:fresh --tenant a",
        "tenancy:fresh --tenant a --preview --confirm",
        "tenancy:fresh --all --confirm",
        "tenancy:seed --tenant a --tenant a",
        "tenancy:fleet rollback --tenant a",
        "tenancy:fleet fresh --tenant a",
        "tenancy:fleet fresh --tenant a -- --preview --confirm",
        "tenancy:fleet rollback --all -- --confirm",
        "tenancy:fleet fresh --tenant a --tenant b -- --confirm",
        "tenancy:fleet rollback --tenant b -- --confirm",
        "tenancy:fleet fresh --tenant unmapped -- --confirm",
        "tenancy:fleet seed --tenant a --tenant a",
        "tenancy:fleet seed --central",
        "tenancy:fleet migrate --tenant a -- --include-pending",
    ] {
        app.command(command).await.assert_failed();
    }
    for (command, expected) in [
        (
            "tenancy:fleet rollback --tenant a -- --preview",
            "a rollback preview 1 changes",
        ),
        (
            "tenancy:fleet fresh --tenant a -- --preview",
            "a fresh preview 2 changes",
        ),
        (
            "tenancy:fleet seed --tenant a -- --preview",
            "a seed preview 1 changes",
        ),
    ] {
        app.command(command)
            .await
            .assert_successful()
            .assert_output_contains(expected);
    }
    assert_eq!(inspect(connect("fleet55_a_db")?).await?, before_a);
    assert_eq!(inspect(connect("fleet55_b_db")?).await?, before_b);
    assert_eq!(inspect(connect("fleet55_central")?).await?, central_before);
    assert_eq!(receipts(&a).await?, a_receipts);
    assert_eq!(receipts(&b).await?, b_receipts);
    app.command("tenancy:fleet rollback --tenant a -- --confirm")
        .await
        .assert_successful()
        .assert_output_contains("a rollback applied 1 changes");
    let rolled_back = inspect(connect("fleet55_a_db")?).await?;
    assert_eq!(rolled_back.records, None);
    assert_eq!(rolled_back.history, Some(0));
    app.command("tenancy:fresh --tenant a --confirm")
        .await
        .assert_successful();
    for expected in ["a seed applied 1 changes", "a seed applied 0 changes"] {
        app.command("tenancy:seed --tenant a")
            .await
            .assert_successful()
            .assert_output_contains(expected);
    }
    let seeded = inspect(connect("fleet55_a_db")?).await?;
    assert_eq!(seeded.records, Some(2));
    assert_eq!(seeded.history, Some(2));
    app.command("tenancy:fleet fresh --tenant a -- --confirm")
        .await
        .assert_successful()
        .assert_output_contains("a fresh applied 3 changes");
    assert_eq!(inspect(connect("fleet55_a_db")?).await?, before_a);

    let events = receipts(&a).await?;
    for operation in [
        DatabaseOperation::Rollback,
        DatabaseOperation::Fresh,
        DatabaseOperation::Seed,
    ] {
        assert!(events.iter().any(|event| {
            event.operation == operation && event.outcome == DatabaseOutcome::Succeeded
        }));
    }
    FAIL_SEED.store(true, Ordering::SeqCst);
    app.command("tenancy:fleet seed --tenant a")
        .await
        .assert_failed()
        .assert_output_contains("a seed failed");
    if transactional_ddl {
        assert_eq!(receipts(&a).await?, events);
        assert_eq!(inspect(connect("fleet55_a_db")?).await?, before_a);
        app.command("tenancy:fleet seed --tenant a")
            .await
            .assert_successful();
        assert_eq!(inspect(connect("fleet55_a_db")?).await?, seeded);
    } else {
        let failed = receipts(&a).await?;
        assert_eq!(failed.len(), events.len() + 1);
        assert_eq!(failed.last().unwrap().outcome, DatabaseOutcome::Unconfirmed);
        for command in [
            "tenancy:fleet seed --tenant a -- --preview",
            "tenancy:fleet seed --tenant a",
        ] {
            app.command(command).await.assert_failed();
        }
        assert_eq!(receipts(&a).await?, failed);
    }
    assert_eq!(inspect(connect("fleet55_b_db")?).await?, before_b);
    assert_eq!(inspect(connect("fleet55_central")?).await?, central_before);
    assert_eq!(receipts(&b).await?, b_receipts);
    Ok(())
}

#[cfg(feature = "postgres")]
pub async fn exercise_postgres_cli(
    executable: &std::ffi::OsStr,
    directory: &std::path::Path,
    connect: impl Fn(&str) -> Result<Connection>,
) -> Result<()> {
    let run = |command: &str, expected: Option<&str>| -> Result<()> {
        let output = std::process::Command::new(executable)
            .args(command.split_whitespace())
            .env(
                "TENANCY_FLEET_FIXTURE_REGISTRY",
                directory.join("registry.db"),
            )
            .current_dir(directory)
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.success(),
            expected.is_some(),
            "{command}: {stdout}{stderr}"
        );
        if let Some(expected) = expected {
            assert!(stdout.contains(expected), "{command}: {stdout}{stderr}");
        }
        Ok(())
    };
    let a = || connect("fleet55_a_db");
    let before_a = inspect(a()?).await?;
    let before_b = inspect(connect("fleet55_b_db")?).await?;
    let before_central = inspect(connect("fleet55_central")?).await?;
    run(
        "tenancy:fleet fresh --tenant a -- --confirm",
        Some("a fresh applied"),
    )?;
    let fresh_a = inspect(a()?).await?;
    run("tenancy:fleet rollback --tenant a", None)?;
    run("tenancy:fleet fresh --tenant b -- --confirm", None)?;
    run(
        "tenancy:fleet fresh --tenant a -- --preview",
        Some("a fresh preview"),
    )?;
    assert_eq!(inspect(a()?).await?, fresh_a);
    run(
        "tenancy:fleet rollback --tenant a -- --confirm",
        Some("a rollback applied"),
    )?;
    assert_eq!(inspect(a()?).await?.records, None);
    run(
        "tenancy:fleet fresh --tenant a -- --confirm",
        Some("a fresh applied"),
    )?;
    assert_eq!(inspect(a()?).await?.records, Some(1));
    run(
        "tenancy:fleet seed --tenant a",
        Some("a seed applied 1 changes"),
    )?;
    run(
        "tenancy:fleet seed --tenant a",
        Some("a seed applied 0 changes"),
    )?;
    assert_eq!(inspect(a()?).await?, before_a);
    assert_eq!(inspect(connect("fleet55_b_db")?).await?, before_b);
    assert_eq!(inspect(connect("fleet55_central")?).await?, before_central);
    Ok(())
}
