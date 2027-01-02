//! Copied into the generated fixture's src/lib.rs.
use laravel::{
    Application,
    config::{
        Env,
        database::{ConnectionConfig, Database, SqliteOptions},
    },
    db::DatabaseManager,
    testing::MakesConsoleRequests,
};
use stero_tenancy::{
    Authority, DatabaseAdapter, TenancyConfig,
    persistent_registry::native::{NativeProtection, StoreFormat},
    run_central,
};
mod grants;
mod models {
    pub mod domain;
    pub mod tenant;
}
laravel::db::migrations!(fn migrations = "database/migrations");

const FIRST: &str = "971ad30f-2614-4ba6-adb3-84c50469babc";
const WORKER: &str = "TENANCY_PUBLISHED_TEST_WORKER";

fn target() -> laravel::Result<(ConnectionConfig, DatabaseAdapter)> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    match include_str!("driver") {
        "sqlite" => {
            let root = std::env::current_dir()?;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
            let path = root.join("central.sqlite");
            if std::env::var_os(WORKER).is_none() {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)?;
            }
            Ok((
                ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
                DatabaseAdapter::Sqlite,
            ))
        }
        #[cfg(feature = "postgres")]
        "postgres" => {
            use laravel::config::database::{PostgresOptions, SslMode};
            Ok((
                ConnectionConfig::postgres(
                    PostgresOptions::new()
                        .host("127.0.0.1")
                        .port(std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?)
                        .database("tenancy_native_published")
                        .username("tenancy_native")
                        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
                        .ssl_mode(SslMode::Disable),
                ),
                DatabaseAdapter::Postgres,
            ))
        }
        #[cfg(feature = "mysql")]
        driver @ ("mysql" | "mariadb") => {
            use laravel::config::database::{MySqlOptions, SslMode};
            let options = MySqlOptions::new()
                .host("127.0.0.1")
                .port(std::env::var("TENANCY_NATIVE_MYSQL_PORT")?.parse()?)
                .database("tenancy_native_published")
                .username("tenancy_native")
                .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
                .ssl_mode(SslMode::Disable);
            Ok(if driver == "mysql" {
                (ConnectionConfig::mysql(options), DatabaseAdapter::MySql)
            } else {
                (ConnectionConfig::mariadb(options), DatabaseAdapter::MariaDb)
            })
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn migration_and_explicit_enrollment() -> laravel::Result<()> {
    let (owner, adapter) = target()?;
    let journal = std::env::current_dir()?.join("journal");
    let authority = Authority::new();
    if let Ok(name) = std::env::var(WORKER) {
        let protection = NativeProtection::load(&journal, grants::writer(&owner)?)?;
        return run_central(authority.grant_central()?, async {
            let opened = StoreFormat::Receipts
                .open(&protection, &authority.verifier(), &owner, &[])
                .await;
            if name == "blocked" {
                assert!(opened.is_err());
                assert!(protection.incident(&authority.verifier()).await?.is_some());
            } else {
                opened?
                    .create(
                        &stero_tenancy::TenantId::parse_key::<laravel::str::Uuid>(&name)?,
                        &Default::default(),
                    )
                    .await?;
            }
            Ok::<_, laravel::Error>(())
        })
        .await?;
    }
    let mut database = Database::default();
    database.default = "central".into();
    database.connections.insert("central".into(), owner.clone());
    let configured = database.clone();
    let app = Application::configure()
        .with_migrations(migrations())
        .replace_env(Env::from_iter([("APP_ENV", "testing")]))
        .with_config(move |config, _| config.database = configured)
        .create();
    app.boot().await?;
    let db = app
        .resolve::<DatabaseManager>()
        .await
        .connection("central")?;
    assert!(!db.schema().has_table("tenancy_meta").await?);
    if include_str!("driver") == "sqlite" {
        db.query("CREATE VIEW tenancy_native_receipts AS SELECT 1 AS evidence")
            .unprepared()
            .await?;
        app.command("migrate").await.assert_failed();
        for table in [
            "tenancy_meta",
            "tenancy_native_leases",
            "tenancy_native_pending",
            "tenancy_native_maintenance",
            "tenancy_native_receipts",
        ] {
            assert!(!db.schema().has_table(table).await?, "{table}");
        }
        assert!(db.schema().has_view("tenancy_native_receipts").await?);
        assert_eq!(
            db.query("SELECT COUNT(*) FROM migrations")
                .scalar::<i64>()
                .await?,
            Some(2)
        );
        db.query("DROP VIEW tenancy_native_receipts")
            .unprepared()
            .await?;
    }
    for _ in 0..2 {
        app.command("migrate").await.assert_successful();
    }
    assert_eq!(
        db.query("SELECT COUNT(*) FROM migrations")
            .scalar::<i64>()
            .await?,
        Some(3)
    );
    for table in [
        "tenancy_queue_dispatches",
        "tenancy_queue_unique",
        "tenancy_queue_steps",
        "tenancy_sync_master",
        "tenancy_sync_links",
        "tenancy_sync_events",
        "tenancy_sync_claims",
        "tenancy_sync_failures",
    ] {
        assert!(!db.schema().has_table(table).await?, "{table}");
    }
    assert_eq!(db.query("SELECT COUNT(DISTINCT migration) FROM migrations WHERE migration IN ('0001_01_01_000004_create_tenants_table','0001_01_01_000006_create_domains_table','0001_01_01_000007_create_tenancy_tables')").scalar::<i64>().await?,Some(3));
    assert_eq!(
        db.query("SELECT COUNT(*) FROM tenancy_meta")
            .scalar::<i64>()
            .await?,
        Some(0)
    );
    grants::grant(&db).await?;
    let protection = NativeProtection::provision(&journal, grants::writer(&owner)?)?;
    let mut settings = TenancyConfig::uuid::<models::tenant::Tenant, models::domain::Domain>(
        DatabaseAdapter::Sqlite,
    );
    settings.database.central_connection = Some("central".into());
    settings.database.central_adapter = Some(adapter);
    run_central(authority.grant_central()?, async {
        let verifier = authority.verifier();
        StoreFormat::Receipts
            .initialize(&protection, &verifier, &owner, &[])
            .await?;
        let reloaded = NativeProtection::load(&journal, grants::writer(&owner)?)?;
        settings.validate_database_connections(&database)?;
        let active = StoreFormat::Receipts
            .open(&reloaded, &verifier, &database.connections["central"], &[])
            .await?;
        assert_eq!(
            db.query("SELECT COUNT(*) FROM tenancy_meta WHERE schema_version=4 AND serial=0")
                .scalar::<i64>()
                .await?,
            Some(1)
        );
        let worker = |id: &str| {
            std::process::Command::new(std::env::current_exe()?)
                .env(WORKER, id)
                .args(["--exact", "migration_and_explicit_enrollment"])
                .spawn()
        };
        let mut first = worker(FIRST)?;
        let mut second = worker("971ad30f-2614-4ba6-adb3-84c50469babd")?;
        let outcomes = [first.wait()?, second.wait()?];
        assert!(outcomes.iter().all(std::process::ExitStatus::success));
        assert_eq!(
            db.query("SELECT serial FROM tenancy_meta")
                .scalar::<i64>()
                .await?,
            Some(2)
        );
        assert_eq!(
            db.query("SELECT COUNT(*) FROM tenants")
                .scalar::<i64>()
                .await?,
            Some(2)
        );
        let tenant = stero_tenancy::TenantId::parse_key::<laravel::str::Uuid>(FIRST)?;
        assert!(active.get(&tenant).await?.is_some());
        db.query("UPDATE tenancy_meta SET serial=12")
            .update()
            .await?;
        assert!(worker("blocked")?.wait()?.success());
        db.query("UPDATE tenancy_meta SET serial=2")
            .update()
            .await?;
        assert!(worker("blocked")?.wait()?.success());
        assert!(active.get(&tenant).await.is_err());
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}
