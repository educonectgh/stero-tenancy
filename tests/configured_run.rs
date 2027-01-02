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
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};
use stero_tenancy::{
    Authority, ScopeError, TenantDomain, TenantKeyKind, TenantModel, current_tenant,
    database::TenantConnection,
    provider::{
        CentralTenancy, ConfiguredTenancyProvider, ConfiguredTenantConnection, DatabaseAdapter,
        Facility, IdGeneration, RunPermission, Selection, Tenancy, TenancyConfig,
        TenancyConsoleProvider, TenancyProfile,
    },
    run_central,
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

#[path = "../templates/create_domains.rs"]
mod domains;
#[path = "../templates/create_native_fleet.rs"]
mod native_fleet;
#[path = "../templates/create_native_leases.rs"]
mod native_leases;
#[path = "../templates/create_native_receipts.rs"]
mod native_receipts;
#[path = "../templates/create_queue.rs"]
mod queue_schema;
#[path = "../templates/create_sync.rs"]
mod sync_schema;
#[path = "../templates/create_tenants.rs"]
mod tenants;

fn registry_config(root: &Path, settings: &mut TenancyConfig) -> Database {
    settings.database.central_connection = Some("central".into());
    settings.database.central_adapter = Some(DatabaseAdapter::Sqlite);
    settings.protection_directory = root.join("protection");
    let mut database = Database::default();
    database.add_connection(
        "central",
        ConnectionConfig::sqlite(SqliteOptions::new().filename(root.join("report-central.sqlite"))),
    );
    database
}

async fn enroll(root: &Path) -> laravel::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))?;
    let mut settings = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
    let database = registry_config(root, &mut settings);
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(root.join("report-central.sqlite"))?;
    let db =
        DatabaseManager::new(&database, ".").connect(database.connections["central"].clone())?;
    tenants::migrate(&db).await?;
    domains::migrate(&db).await?;
    native_leases::migrate(&db).await?;
    native_fleet::migrate(&db).await?;
    native_receipts::migrate(&db).await?;
    db.close().await;
    settings.installation.install_uids = vec![rustix::process::getuid().as_raw()];
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(ConfiguredTenancyProvider::default());
        })
        .with_config({
            let db = database.clone();
            let config = settings.clone();
            move |sections, _| {
                sections.set(db);
                sections.set(config);
            }
        })
        .create();
    app.boot().await?;
    app.command("tenancy:install").await.assert_successful();
    app.command("tenancy:install").await.assert_successful();
    let manager = settings.open_registry(&database, root).await?;
    manager
        .central(async {
            for name in ["a", "b"] {
                manager
                    .registry()
                    .create(&name.parse()?, &Default::default())
                    .await?;
            }
            Ok(())
        })
        .await
}

#[tokio::test]
async fn optional_migrations_after_enrollment() -> laravel::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    enroll(root).await?;
    let mut settings = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
    let database = registry_config(root, &mut settings);
    let db =
        DatabaseManager::new(&database, ".").connect(database.connections["central"].clone())?;
    assert!(!db.schema().has_table("tenancy_queue_steps").await?);
    assert!(!db.schema().has_table("tenancy_sync_events").await?);
    queue_schema::migrate(&db).await?;
    assert!(!db.schema().has_table("tenancy_sync_events").await?);
    settings.open_registry(&database, root).await?;
    sync_schema::migrate(&db).await?;
    let manager = settings.open_registry(&database, root).await?;
    manager
        .central(async {
            assert!(manager.registry().get(&"a".parse()?).await?.is_some());
            Ok(())
        })
        .await?;
    assert!(queue_schema::migrate(&db).await.is_err());
    assert!(sync_schema::migrate(&db).await.is_err());
    Ok(())
}

fn host(config: Tenancy) -> Application {
    host_with_servers(config, vec![])
}

fn host_with_servers(config: Tenancy, servers: Vec<(String, ConnectionConfig)>) -> Application {
    host_with_profile(config, servers, None)
}

fn host_with_profile(
    config: Tenancy,
    servers: Vec<(String, ConnectionConfig)>,
    profile: Option<TenancyProfile>,
) -> Application {
    Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::default());
        })
        .with_config(move |app, _| {
            let mut settings = TenancyConfig::new(
                profile.unwrap_or_else(|| text_profile(DatabaseAdapter::Sqlite)),
            );
            let database = registry_config(config.tenants[0].1.parent().unwrap(), &mut settings);
            settings.reports = Tenancy { servers, ..config };
            app.set(database);
            app.set(settings);
            app.set(AtomicUsize::new(0));
        })
        .create()
}

struct School(String);
struct SchoolDomain(String);

impl TenantModel for School {
    type Key = String;
    fn tenant_key(&self) -> &String {
        &self.0
    }
}

impl TenantDomain for SchoolDomain {
    type Key = String;
    fn domain(&self) -> &str {
        "school.example.test"
    }
    fn tenant_key(&self) -> &String {
        &self.0
    }
}

fn text_profile(adapter: DatabaseAdapter) -> TenancyProfile {
    TenancyProfile::new::<School, SchoolDomain>(
        adapter,
        TenantKeyKind::Text,
        IdGeneration::ModelAssigned,
    )
}

#[tokio::test]
async fn unified_config_selects_report_and_only_registered_extensions() -> laravel::Result<()> {
    use std::sync::Arc;
    let root = tempfile::tempdir()?;
    let mut settings = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
    settings.reports = fixture(root.path()).await?;
    let database = registry_config(root.path(), &mut settings);
    settings
        .extensions
        .push(Selection::new(Facility::Feature, "selected"));
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let provider = ConfiguredTenancyProvider::default()
        .extension(Facility::Feature, "selected", move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .extension(Facility::Feature, "disabled", |_, _| {
            panic!("disabled extension ran")
        });
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_config(move |config, _| {
            config.set(settings);
            config.set(database);
            config.set(AtomicUsize::new(0));
        })
        .create();
    app.boot().await?;
    app.command(RUN).await.assert_successful();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        app.config().section::<AtomicUsize>().load(Ordering::SeqCst),
        1
    );
    Ok(())
}

#[tokio::test]
async fn missing_extensions_fail_before_registration() {
    use std::sync::Arc;
    let mut settings = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
    settings
        .extensions
        .push(Selection::new(Facility::Feature, "present"));
    settings
        .extensions
        .push(Selection::new(Facility::Cache, "missing"));
    let count = Arc::new(AtomicUsize::new(0));
    let captured = count.clone();
    let provider = ConfiguredTenancyProvider::default().extension(
        Facility::Feature,
        "present",
        move |_, _| {
            captured.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_config(move |config, _| {
            config.set(settings);
        })
        .create();
    assert!(app.boot().await.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn independent_named_database_adapters_validate_every_enabled_pair() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    std::fs::File::create(root.path().join("central.sqlite"))?;
    std::fs::File::create(root.path().join("tenant.sqlite"))?;
    let connections = vec![
        (
            DatabaseAdapter::Sqlite,
            ConnectionConfig::sqlite(
                SqliteOptions::new().filename(root.path().join("central.sqlite")),
            ),
        ),
        #[cfg(feature = "postgres")]
        (
            DatabaseAdapter::Postgres,
            ConnectionConfig::postgres(
                laravel::config::database::PostgresOptions::new().database("central"),
            ),
        ),
        #[cfg(feature = "mysql")]
        (
            DatabaseAdapter::MySql,
            ConnectionConfig::mysql(
                laravel::config::database::MySqlOptions::new().database("central"),
            ),
        ),
        #[cfg(feature = "mysql")]
        (
            DatabaseAdapter::MariaDb,
            ConnectionConfig::mariadb(
                laravel::config::database::MySqlOptions::new().database("central"),
            ),
        ),
    ];
    // No database is opened: this tests configuration intersections only.
    for (central, central_connection) in &connections {
        if *central != DatabaseAdapter::Sqlite {
            let mut settings = TenancyConfig::new(text_profile(*central));
            settings.database.central_connection = Some("central".into());
            let mut native = Database::default();
            native.add_connection("central", central_connection.clone());
            let error = settings
                .open_registry(&native, root.path())
                .await
                .err()
                .expect("server registry must require a restricted writer");
            assert_eq!(
                error.to_string(),
                "configure tenancy.writer_connection for the restricted central writer"
            );
        }
        for (tenant, tenant_connection) in &connections {
            let mut settings = TenancyConfig::new(text_profile(*tenant));
            settings.database.central_connection = Some("central".into());
            settings.database.central_adapter = Some(*central);
            settings.database.tenant_template = Some("tenant-template".into());
            settings
                .extensions
                .push(Selection::new(Facility::Database, "test"));
            let mut native = Database::default();
            native
                .connections
                .insert("central".into(), central_connection.clone());
            let mut tenant_connection = tenant_connection.clone();
            match &mut tenant_connection.source {
                laravel::config::database::Source::Sqlite(options) => {
                    options.filename = root.path().join("tenant.sqlite")
                }
                #[cfg(feature = "postgres")]
                laravel::config::database::Source::Postgres(options) => {
                    options.database = Some("tenant".into())
                }
                #[cfg(feature = "mysql")]
                laravel::config::database::Source::MySql(options)
                | laravel::config::database::Source::MariaDb(options) => {
                    options.database = Some("tenant".into())
                }
                _ => unreachable!(),
            }
            native
                .connections
                .insert("tenant-template".into(), tenant_connection);
            settings.validate_database_connections(&native)?;
            let mut unbound = settings.clone();
            unbound.extensions.clear();
            assert!(unbound.validate_database_connections(&native).is_err());
            settings.database.central_adapter = None;
            settings.validate_database_connections(&native)?;
            settings.database.central_adapter = Some(*central);
            if central != tenant {
                settings.database.central_adapter = Some(*tenant);
                assert!(settings.validate_database_connections(&native).is_err());
                settings.database.central_adapter = Some(*central);
            }
            native
                .connections
                .insert("tenant-template".into(), central_connection.clone());
            assert!(settings.validate_database_connections(&native).is_err());
            native.connections.remove("central");
            assert!(settings.validate_database_connections(&native).is_err());
        }
    }
    Ok(())
}

#[tokio::test]
async fn mismatched_central_connection_fails_before_any_factory_runs() {
    assert_factory_blocked(false).await;
}

#[tokio::test]
async fn default_central_cannot_be_the_tenant_template_before_factory_runs() {
    assert_factory_blocked(true).await;
}

async fn assert_factory_blocked(use_default: bool) {
    use std::sync::Arc;
    let mut settings = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
    settings.database.central_connection = Some("central".into());
    settings.database.central_adapter = Some(DatabaseAdapter::Sqlite);
    settings
        .extensions
        .push(Selection::new(Facility::Feature, "selected"));
    let mut native = Database::default();
    native.connections.insert(
        "central".into(),
        ConnectionConfig::new("sqlite://untrusted-url.sqlite"),
    );
    let root = tempfile::tempdir().unwrap();
    if use_default {
        let path = root.path().join("tenant.sqlite");
        std::fs::File::create(&path).unwrap();
        settings.database.central_connection = None;
        settings.database.central_adapter = None;
        settings.database.tenant_template = Some("tenant".into());
        native.default = "tenant".into();
        native.add_connection(
            "tenant",
            ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
        );
    }
    let count = Arc::new(AtomicUsize::new(0));
    let captured = count.clone();
    let provider = ConfiguredTenancyProvider::default().extension(
        Facility::Feature,
        "selected",
        move |_, _| {
            captured.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_config(move |config, _| {
            config.set(settings);
            config.set(native);
            if use_default {
                config.set(CentralTenancy {
                    connection: None,
                    install_uids: vec![rustix::process::getuid().as_raw()],
                });
            }
        })
        .create();
    assert!(app.boot().await.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn named_central_url_takes_precedence_over_default_and_rejects_override_conflict()
-> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let central = root.path().join("central.sqlite");
    let tenant = root.path().join("tenant.sqlite");
    use std::os::unix::fs::PermissionsExt;
    std::fs::File::create(&central)?.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    std::fs::File::create(&tenant)?;
    let mut db = Database {
        default: "default".into(),
        ..Database::default()
    };
    db.add_connection(
        "default",
        ConnectionConfig::sqlite(SqliteOptions::new().filename(&tenant)),
    );
    db.add_connection(
        "central",
        ConnectionConfig::new(format!("sqlite://{}?mode=rw", central.display())),
    );
    let mut settings = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
    settings.database.central_connection = Some("central".into());
    settings.database.central_adapter = Some(DatabaseAdapter::Sqlite);
    settings
        .reports
        .tenants
        .push(("school-a".into(), tenant.clone()));
    let uid = rustix::process::getuid().as_raw();
    let operator = CentralTenancy {
        connection: None,
        install_uids: vec![uid],
    };
    let resolved = operator.resolve_connection(&db, &settings.database, root.path())?;
    assert!(
        matches!(resolved.source, laravel::config::database::Source::Sqlite(options) if options.filename == central)
    );
    let wrong = CentralTenancy {
        connection: Some(ConnectionConfig::sqlite(
            SqliteOptions::new().filename(&tenant),
        )),
        install_uids: vec![uid],
    };
    assert!(
        wrong
            .resolve_connection(&db, &settings.database, root.path())
            .is_err()
    );
    let mut missing = settings.database.clone();
    missing.central_connection = Some("unknown".into());
    assert!(
        operator
            .resolve_connection(&db, &missing, root.path())
            .is_err()
    );
    #[cfg(feature = "postgres")]
    {
        let mut mismatch = settings.database.clone();
        mismatch.central_adapter = Some(DatabaseAdapter::Postgres);
        assert!(
            operator
                .resolve_connection(&db, &mismatch, root.path())
                .is_err()
        );
    }
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(ConfiguredTenancyProvider::default());
        })
        .with_config(move |config, _| {
            config.set(db);
            config.set(settings);
            config.set(operator);
        })
        .create();
    app.boot().await?;
    app.command("list").await.assert_successful();
    assert_eq!(std::fs::metadata(&central)?.len(), 0);
    let missing = app.command("tenancy:install").await;
    missing.assert_failed();
    assert!(
        missing
            .error_output()
            .contains("migrate --database central"),
        "{}",
        missing.error_output()
    );
    assert_eq!(std::fs::metadata(tenant)?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn configured_installer_without_authority_explains_missing_adapter() {
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(ConfiguredTenancyProvider::default());
        })
        .with_config(|config, _| {
            config.set(TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite)));
        })
        .create();
    let result = app.command("tenancy:install").await;
    result.assert_failed();
    // Review the actual command presentation, not a simulated diagnostic.
    assert!(
        result
            .error_output()
            .contains("no authorized central schema adapter")
    );
}

#[tokio::test]
async fn identification_requires_middleware_even_without_other_extensions() {
    use stero_tenancy::identification::{Config, Host, Mode, Route};
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(ConfiguredTenancyProvider::default());
        })
        .with_config(|config, _| {
            let mut tenancy = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
            tenancy.identification = Some(Config {
                central: vec!["central.test".into()],
                routes: vec![Route::new("/orders", Mode::Tenant, Host::Domain)],
                ..Default::default()
            });
            config.set(tenancy);
        })
        .create();
    let error = app.boot().await.expect_err("unprotected routes");
    assert!(error.to_string().contains("exactly one .ingress"));
}

#[tokio::test]
async fn duplicate_operator_policy_refuses_boot() {
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(ConfiguredTenancyProvider::default());
        })
        .with_config(|config, _| {
            let mut tenancy = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
            tenancy.installation.install_uids = vec![1];
            config.set(tenancy);
            config.set(CentralTenancy {
                connection: None,
                install_uids: vec![2],
            });
        })
        .create();
    let error = app.boot().await.expect_err("merged operator allowlists");
    assert!(
        error
            .to_string()
            .contains("configure tenancy.installation only once")
    );
}

#[tokio::test]
async fn duplicate_configured_provider_refuses_boot() {
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(ConfiguredTenancyProvider::default());
            providers.add(ConfiguredTenancyProvider::default());
        })
        .with_config(|config, _| {
            config.set(TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite)));
        })
        .create();
    let error = app.boot().await.expect_err("duplicate provider booted");
    assert!(
        error
            .to_string()
            .contains("register ConfiguredTenancyProvider only once")
    );
}

#[tokio::test]
async fn configured_installer_rejects_hard_link_to_unified_report_database() -> laravel::Result<()>
{
    let root = tempfile::tempdir()?;
    let central_path = root.path().join("central.sqlite");
    let tenant_alias = root.path().join("tenant.sqlite");
    std::fs::File::create(&central_path)?;
    std::fs::hard_link(&central_path, &tenant_alias)?;
    let mut settings = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
    settings.reports.tenants.push(("a".into(), tenant_alias));
    settings.reports.permissions.push(allow(
        rustix::process::getuid().as_raw(),
        "a",
        "Morning report",
    ));
    let connection = ConnectionConfig::sqlite(SqliteOptions::new().filename(&central_path));
    let mut named = settings.clone();
    named.database.central_connection = Some("central".into());
    named.database.central_adapter = Some(DatabaseAdapter::Sqlite);
    let mut native = Database::default();
    native
        .connections
        .insert("central".into(), connection.clone());
    assert!(named.validate_database_connections(&native).is_err());
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(ConfiguredTenancyProvider::default());
        })
        .with_commands(|commands, _| {
            commands.add::<Report>();
        })
        .with_config(move |config, _| {
            config.set(settings);
            config.set(AtomicUsize::new(0));
            config.set(CentralTenancy {
                connection: Some(connection),
                install_uids: vec![rustix::process::getuid().as_raw()],
            });
        })
        .create();
    app.boot().await?;
    let result = app.command("tenancy:install").await;
    result.assert_failed();
    assert!(result.error_output().contains("conflicting tenant mapping"));
    let report = app.command(RUN).await;
    report.assert_failed();
    assert!(
        report
            .error_output()
            .contains("may identify the same database")
    );
    assert_eq!(calls(&app), 0);
    assert_eq!(std::fs::metadata(central_path)?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn selected_adapter_is_enforced_before_dispatch() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let config = fixture(root.path()).await?;
    let valid = host_with_profile(
        config.clone(),
        vec![],
        Some(text_profile(DatabaseAdapter::Sqlite)),
    );
    valid.command(RUN).await.assert_successful();
    assert_eq!(calls(&valid), 1);
    for profile in [
        TenancyProfile::default(),
        text_profile(DatabaseAdapter::Postgres),
        text_profile(DatabaseAdapter::MySql),
        text_profile(DatabaseAdapter::MariaDb),
    ] {
        let app = host_with_profile(config.clone(), vec![], Some(profile));
        app.command(RUN).await.assert_failed();
        assert_eq!(calls(&app), 0);
    }
    let app = host_with_profile(
        config,
        vec![(
            "server".into(),
            ConnectionConfig::new("postgres://unused/fixture"),
        )],
        Some(text_profile(DatabaseAdapter::Sqlite)),
    );
    app.command(RUN).await.assert_failed();
    assert_eq!(calls(&app), 0);
    Ok(())
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
async fn exercise_servers(
    adapter: DatabaseAdapter,
    a: ConnectionConfig,
    b: ConnectionConfig,
    absent: ConnectionConfig,
    markers: (&str, &str),
) -> laravel::Result<()> {
    let uid = rustix::process::getuid().as_raw();
    let root = tempfile::tempdir()?;
    enroll(root.path()).await?;
    let host = |bindings: Vec<(String, ConnectionConfig)>| {
        let mut settings = TenancyConfig::new(text_profile(adapter));
        settings.database.central_connection = Some("central".into());
        settings.database.central_adapter = Some(DatabaseAdapter::Sqlite);
        settings.reports.permissions =
            vec![allow(uid, "a", "Morning report"), allow(uid, "b", "fail")];
        settings.reports.servers = bindings;
        let database = registry_config(root.path(), &mut settings);
        Application::configure()
            .replace_env(Env::default())
            .with_providers(|providers| {
                providers.add(ConfiguredTenancyProvider::default());
            })
            .with_commands(|commands, _| {
                commands.add::<Report>();
            })
            .with_config(move |config, _| {
                config.set(settings);
                config.set(database);
                config.set(AtomicUsize::new(0));
            })
            .create()
    };
    let app = host(vec![("a".into(), a.clone()), ("b".into(), b.clone())]);
    app.command("list").await.assert_successful();
    for invalid in [
        "tenancy:run --tenant unknown -- school:report --label 'Morning report'",
        "tenancy:run --tenant b -- school:report --label 'Morning report'",
        "tenancy:run --tenant a -- school:report --label fail",
    ] {
        app.command(invalid).await.assert_failed();
    }
    assert_eq!(calls(&app), 0);
    app.command(RUN)
        .await
        .assert_successful()
        .assert_output_contains(&format!("a {}", markers.0));
    app.command("tenancy:run --tenant b -- school:report --label fail")
        .await
        .assert_exit_code(7)
        .assert_output_contains(&format!("b {}", markers.1));
    app.command(RUN)
        .await
        .assert_successful()
        .assert_output_contains(&format!("a {}", markers.0));
    assert_eq!(calls(&app), 3);
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    for bindings in [
        vec![("a".into(), absent), ("b".into(), b.clone())],
        vec![("a".into(), a.clone()), ("b".into(), a)],
    ] {
        let denied = host(bindings);
        denied.command(RUN).await.assert_failed();
        assert_eq!(calls(&denied), 0);
    }
    let db = DatabaseManager::new(&Database::default(), ".").connect(ConnectionConfig::sqlite(
        SqliteOptions::new().filename(root.path().join("report-central.sqlite")),
    ))?;
    assert!(!db.schema().has_table("records").await?);
    assert_eq!(
        db.query("SELECT COUNT(*) FROM tenancy_revisions")
            .scalar::<i64>()
            .await?,
        Some(2)
    );
    db.close().await;
    Ok(())
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL fixtures from tests/support/postgres_lab.sql"]
async fn configured_postgres_reports() -> laravel::Result<()> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let port = std::env::var("TENANCY_POSTGRES_PORT")?.parse()?;
    let endpoint = PostgresOptions::new()
        .host("127.0.0.1")
        .port(port)
        .ssl_mode(SslMode::Disable);
    let a = endpoint
        .clone()
        .database("tenancy_a")
        .username("tenancy_a_user")
        .password("fixture-a");
    let b = endpoint
        .database("tenancy_b")
        .username("tenancy_b_user")
        .password("fixture-b");
    exercise_servers(
        DatabaseAdapter::Postgres,
        ConnectionConfig::postgres(a.clone()),
        ConnectionConfig::postgres(b),
        ConnectionConfig::postgres(a.database("missing_fixture")),
        ("A", "B"),
    )
    .await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires a disposable MySQL or MariaDB fixture server"]
async fn configured_mysql_reports() -> laravel::Result<()> {
    use laravel::config::database::{MySqlOptions, SslMode};
    let port = std::env::var("TENANCY_MYSQL_PORT")?.parse()?;
    let flavor = std::env::var("TENANCY_MYSQL_FLAVOR")?;
    let connection = match flavor.as_str() {
        "mysql" => ConnectionConfig::mysql,
        "mariadb" => ConnectionConfig::mariadb,
        _ => return Err(std::io::Error::other("invalid fixture dialect").into()),
    };
    let endpoint = MySqlOptions::new()
        .host("127.0.0.1")
        .port(port)
        .ssl_mode(SslMode::Disable);
    let manager = DatabaseManager::new(&Database::default(), ".");
    let admin = manager.connect(connection(endpoint.clone().password("fixture-admin")))?;
    for sql in [
        "CREATE DATABASE run_fixture_a",
        "CREATE DATABASE run_fixture_b",
        "CREATE USER 'run_fixture_a'@'%' IDENTIFIED BY 'fixture-a'",
        "CREATE USER 'run_fixture_b'@'%' IDENTIFIED BY 'fixture-b'",
        "GRANT SELECT ON run_fixture_a.* TO 'run_fixture_a'@'%'",
        "GRANT SELECT ON run_fixture_b.* TO 'run_fixture_b'@'%'",
        "CREATE TABLE run_fixture_a.records (id BIGINT PRIMARY KEY, marker VARCHAR(64) NOT NULL)",
        "CREATE TABLE run_fixture_b.records (id BIGINT PRIMARY KEY, marker VARCHAR(64) NOT NULL)",
        "INSERT INTO run_fixture_a.records VALUES (1, 'alpha')",
        "INSERT INTO run_fixture_b.records VALUES (1, 'beta')",
    ] {
        admin.query(sql).unprepared().await?;
    }
    let a = endpoint
        .clone()
        .database("run_fixture_a")
        .username("run_fixture_a")
        .password("fixture-a");
    let b = endpoint
        .database("run_fixture_b")
        .username("run_fixture_b")
        .password("fixture-b");
    let result = exercise_servers(
        match flavor.as_str() {
            "mysql" => DatabaseAdapter::MySql,
            "mariadb" => DatabaseAdapter::MariaDb,
            _ => unreachable!(),
        },
        connection(a.clone()),
        connection(b),
        connection(a.database("missing_fixture")),
        ("alpha", "beta"),
    )
    .await;
    for sql in [
        "DROP DATABASE run_fixture_a",
        "DROP DATABASE run_fixture_b",
        "DROP USER 'run_fixture_a'@'%'",
        "DROP USER 'run_fixture_b'@'%'",
    ] {
        admin.query(sql).unprepared().await?;
    }
    admin.close().await;
    result
}

fn calls(app: &Application) -> usize {
    app.config().section::<AtomicUsize>().load(Ordering::SeqCst)
}

#[tokio::test]
async fn server_config_never_overrides_a_sqlite_binding_or_uses_a_url() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let config = fixture(root.path()).await?;
    for name in ["a", "server-only"] {
        let app = host_with_servers(
            config.clone(),
            vec![(
                name.into(),
                ConnectionConfig::new("postgres://unused/fixture"),
            )],
        );
        app.command("list").await.assert_successful();
        app.command(RUN).await.assert_failed();
        assert_eq!(calls(&app), 0);
    }
    Ok(())
}

const RUN: &str = "tenancy:run --tenant a -- school:report --label 'Morning report'";

fn allow(uid: u32, tenant: &str, label: &str) -> RunPermission {
    RunPermission::new::<Report>(uid, tenant, &["--label", label])
}

async fn fixture(root: &Path) -> laravel::Result<Tenancy> {
    enroll(root).await?;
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
        servers: vec![],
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
            let mut settings = TenancyConfig::new(text_profile(DatabaseAdapter::Sqlite));
            let database = registry_config(config.tenants[0].1.parent().unwrap(), &mut settings);
            settings.reports = config;
            app.set(database);
            app.set(settings);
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
