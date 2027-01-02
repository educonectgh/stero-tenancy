use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

#[cfg(unix)]
#[path = "support/consumer.rs"]
mod consumer;
#[path = "support/interactive.rs"]
mod interactive;

const MAIN: &str = r#"use laravel::Application;

fn main() -> std::process::ExitCode {
    // Application::configure() in a comment must stay intact.
    Application::configure().create().run()
}
"#;

fn fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let laravel_version = env!("LARAVEL_RUST_VERSION");
    fs::write(
        dir.path().join("Cargo.toml"),
        format!(
            r#"[package]
name = "tenancy-install-fixture"
version = "0.1.0"
edition = "2024"

[dependencies]
laravel-rust = {{ version = "={laravel_version}", default-features = false }}
stero-tenancy = {{ path = {package:?} }}

[dev-dependencies]
tokio = {{ version = "=1.54.1", features = ["macros", "rt-multi-thread"] }}
"#
        ),
    )
    .unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/main.rs"), MAIN).unwrap();
    dir
}

fn install(root: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stero-tenancy"))
        .arg("tenancy:install")
        .arg(root)
        .output()
        .unwrap()
}

fn feature_fixture(features: &str) -> TempDir {
    let dir = fixture();
    let manifest = dir.path().join("Cargo.toml");
    let source = fs::read_to_string(&manifest).unwrap().replace(
        "stero-tenancy = { path =",
        &format!("stero-tenancy = {{ default-features = false, features = [{features}], path ="),
    );
    fs::write(&manifest, source).unwrap();
    dir
}

fn assert_install_requires_sqlite(features: &str) {
    let dir = feature_fixture(features);
    let root = dir.path();
    let result = install(root);
    assert!(
        !result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("enable a stero-tenancy database feature (sqlite, postgres or mysql)")
    );
    assert_eq!(fs::read_to_string(root.join("src/main.rs")).unwrap(), MAIN);
    assert!(!root.join("src/config").exists());
    assert!(!root.join("src/providers").exists());
    assert!(!root.join("database/migrations").exists());
}

fn assert_install_generates_files(features: &str) {
    let dir = feature_fixture(features);
    let root = dir.path();
    success(install(root));
    assert!(root.join("src/config/tenancy.rs").is_file());
    assert!(
        root.join("src/providers/tenant_service_provider.rs")
            .is_file()
    );
    assert!(
        root.join("database/migrations/2027_01_02_145542_create_tenants_table.rs")
            .is_file()
    );
}

#[test]
fn reinstall_preserves_application_columns_and_indexes() {
    let dir = fixture();
    let root = dir.path();
    success(install(root));
    for name in [
        "2027_01_02_145542_create_tenants_table",
        "2027_01_02_145543_create_domains_table",
    ] {
        let path = root.join(format!("database/migrations/{name}.rs"));
        let original = fs::read_to_string(&path).unwrap();
        assert!(!original.contains("identity_hash"));
        let custom = original.replace("|table| {", "|table| { table.string(\"label\").index();");
        assert_ne!(original, custom);
        fs::write(&path, &custom).unwrap();
        success(install(root));
        assert_eq!(fs::read_to_string(path).unwrap(), custom);
    }
    let path = root.join("database/migrations/2027_01_02_145544_create_tenancy_tables.rs");
    let original = fs::read_to_string(&path).unwrap();
    let modified = original.replace("tenancy_revisions", "custom_identities");
    assert_ne!(original, modified);
    fs::write(&path, &modified).unwrap();
    assert!(!install(root).status.success());
    assert_eq!(fs::read_to_string(path).unwrap(), modified);
}

#[test]
fn standalone_rejects_missing_application() {
    let dir = tempfile::tempdir().unwrap();
    let run = |command: &str| {
        Command::new(env!("CARGO_BIN_EXE_stero-tenancy"))
            .arg(command)
            .current_dir(dir.path())
            .output()
            .unwrap()
    };
    assert!(success(run("list")).contains("tenancy:install"));
    assert!(!run("tenancy:migrate").status.success());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn inertia_alone_does_not_enable_tenancy_database_support() {
    assert_install_requires_sqlite(r#""inertia""#);
}

#[test]
fn inertia_with_explicit_sqlite_supports_tenancy_installation() {
    assert_install_generates_files(r#""sqlite", "inertia""#);
}

#[test]
fn redis_alone_does_not_enable_tenancy_database_support() {
    assert_install_requires_sqlite(r#""redis""#);
}

#[test]
fn redis_with_explicit_sqlite_supports_tenancy_installation() {
    assert_install_generates_files(r#""sqlite", "redis""#);
}

#[test]
fn server_only_scaffolds_compile_with_native_tenancy_apis() {
    for (feature, adapter, catalog) in [
        (
            "postgres",
            "Postgres",
            "TenantDatabases::postgres_native(&admission, [], None).await",
        ),
        (
            "mysql",
            "MySql",
            "TenantDatabases::mysql_native(&admission, stero_tenancy::database::MySqlFlavor::MySql, [], _limits).await",
        ),
    ] {
        let dir = feature_fixture(&format!("\"{feature}\""));
        let root = dir.path();
        success(install(root));
        let config = fs::read_to_string(root.join("src/config/tenancy.rs")).unwrap();
        assert!(config.contains(&format!("DatabaseAdapter::{adapter}")));
        fs::create_dir(root.join("tests")).unwrap();
        let probe = r#"
use laravel::config::database::{ConnectionConfig, Database};
use std::path::Path;
use stero_tenancy::{
    AuthorityVerifier, ConfiguredTenancyProvider, TenancyConfig, TenancyManager, TenantId,
    database::{ServerPoolLimits, TenantDatabases},
    durable::run_durable_tenant,
    persistent_registry::native::{NativeProtection, NativeRegistry, StoreFormat},
    provider::ConfiguredTenantConnection,
};

laravel::db::migrations!(fn central_migrations = "database/migrations");

#[allow(dead_code)]
async fn enroll(
    protection: &NativeProtection,
    verifier: &AuthorityVerifier,
    central: &ConnectionConfig,
) -> laravel::Result<NativeRegistry> {
    StoreFormat::Admission.initialize(protection, verifier, central, &[]).await
}

#[allow(dead_code)]
async fn provider(
    settings: &TenancyConfig,
    database: &Database,
    base: &Path,
) -> laravel::Result<ConfiguredTenancyProvider> {
    let admission: TenancyManager = settings.open_registry(database, base).await?;
    Ok(ConfiguredTenancyProvider::from_registry(admission))
}

#[allow(dead_code)]
async fn catalog(
    admission: TenancyManager,
    _limits: ServerPoolLimits,
) -> laravel::Result<TenantDatabases> {
    admission.central(async { SERVER_CATALOG }).await
}

#[allow(dead_code)]
async fn execute(
    admission: &TenancyManager,
    id: &TenantId,
    connection: &ConfiguredTenantConnection,
) -> laravel::Result<()> {
    let grant = admission.central(async {
        let candidate = admission.observe(id).await?;
        Ok(admission.authorize(candidate)?)
    }).await?;
    run_durable_tenant(grant, async {
        let _: &stero_tenancy::database::TenantConnection = connection;
        Ok(())
    }).await
}
"#;
        fs::write(
            root.join("tests/server_api.rs"),
            probe.replace("SERVER_CATALOG", catalog),
        )
        .unwrap();
        cargo(root, &["check", "--offline", "--all-targets"]);
    }
}

#[test]
fn native_provisioner_annotations_compile_with_and_without_sqlite() {
    let probe = r#"
use laravel::config::database::DRIVEROptions;
use stero_tenancy::{
    TenancyManager,
    database::{NativeDRIVERProvisioner, DRIVERProvisioner, ServerAllocation},
    persistent_registry::native::NativeRegistry,
};

pub fn provisioner(
    admission: &TenancyManager,
    admin: DRIVEROptions,
    allocation: ServerAllocation,
) -> laravel::Result<NativeDRIVERProvisioner> {
    let native: NativeDRIVERProvisioner =
        DRIVERProvisioner::native(admission, FLAVORadmin, "fixture_", "_db", allocation)?;
    let explicit: DRIVERProvisioner<NativeRegistry> = native;
    Ok(explicit)
}
"#;
    for (feature, driver, flavor) in [
        ("postgres", "Postgres", ""),
        (
            "mysql",
            "MySql",
            "stero_tenancy::database::MySqlFlavor::MySql, ",
        ),
    ] {
        let source = probe.replace("DRIVER", driver).replace("FLAVOR", flavor);
        let bare = format!("pub type Bare = stero_tenancy::database::{driver}Provisioner;");
        for sqlite in ["", r#", "sqlite""#] {
            let features = format!("\"{feature}\"{sqlite}");
            let dir = feature_fixture(&features);
            let root = dir.path();
            fs::write(root.join("src/lib.rs"), &source).unwrap();
            cargo(root, &["check", "--offline", "--lib"]);
            println!("Native provisioner annotations compile with [{features}]");

            let main = root.join("src/main.rs");
            let args = ["check", "--offline", "--bins"];
            if sqlite.is_empty() {
                fs::write(&main, format!("{bare}\nfn main() {{}}\n")).unwrap();
                let output = cargo_output(root, &args);
                let errors = String::from_utf8_lossy(&output.stderr);
                assert!(!output.status.success(), "{driver} accepted a bare type");
                assert!(errors.contains("error[E0107]"), "{driver}: {errors}");
            } else {
                fs::write(
                    main,
                    format!(
                        r#"{bare}
use stero_tenancy::{{database::{driver}Provisioner, persistent_registry::SqliteRegistry}};
pub fn legacy(p: {driver}Provisioner<SqliteRegistry>) -> Bare {{ p }}
fn main() {{}}
"#
                    ),
                )
                .unwrap();
                cargo(root, &args);
            }
        }
    }
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn cargo(root: &Path, args: &[&str]) -> String {
    success(cargo_output(root, args))
}

fn fixture_target() -> std::path::PathBuf {
    std::env::var_os("TENANCY_INSTALLER_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("target"))
}

fn cargo_output(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO"))
        .args(args)
        .current_dir(root)
        .env("CARGO_TARGET_DIR", fixture_target())
        .output()
        .unwrap()
}

#[test]
#[ignore = "requires psql and a fresh disposable PostgreSQL fixture"]
fn freshly_scaffolded_postgres_app_installs_central_schema_from_config() {
    let dir = fixture();
    let root = dir.path();
    let port: u16 = std::env::var("TENANCY_POSTGRES_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let uid: u32 = success(Command::new("id").arg("-u").output().unwrap())
        .trim()
        .parse()
        .unwrap();
    let sql = |database: &str, statement: &str| {
        success(
            Command::new("psql")
                .args([
                    "-X",
                    "-v",
                    "ON_ERROR_STOP=1",
                    "-h",
                    "127.0.0.1",
                    "-p",
                    &port.to_string(),
                    "-U",
                    "postgres",
                    "-d",
                    database,
                    "-Atc",
                    statement,
                ])
                .env("PGPASSWORD", "fixture-admin")
                .output()
                .unwrap(),
        )
    };
    for command in [
        "CREATE DATABASE scaffold56_central",
        "CREATE DATABASE scaffold56_tenant",
        "CREATE ROLE scaffold56_writer LOGIN PASSWORD 'fixture-writer'",
        "REVOKE TEMPORARY ON DATABASE scaffold56_central FROM PUBLIC",
        "CREATE ROLE scaffold56_tenant_registry LOGIN PASSWORD 'fixture-tenant'",
    ] {
        sql("postgres", command);
    }
    sql(
        "scaffold56_tenant",
        "CREATE TABLE sentinel (marker text); INSERT INTO sentinel VALUES ('tenant')",
    );
    let manifest = root.join("Cargo.toml");
    let source = fs::read_to_string(&manifest).unwrap().replace(
        "stero-tenancy = { path =",
        "stero-tenancy = { features = [\"postgres\"], path =",
    );
    fs::write(&manifest, source).unwrap();
    fs::write(
        root.join("src/main.rs"),
        MAIN.replace(
            "Application::configure().create()",
            "Application::configure().with_migrations(migrations()).create()",
        ) + "\nlaravel::db::migrations!(fn migrations = \"database/migrations\");\n",
    )
    .unwrap();
    cargo(root, &["generate-lockfile"]);
    success(install(root));
    fs::write(
        root.join("database/migrations/tenant/0001_tenant_only.rs"),
        "compile_error!(\"central migration discovery must not include tenant migrations\");",
    )
    .unwrap();
    let path = root.join("src/config/tenancy.rs");
    let source = fs::read_to_string(&path).unwrap();
    let configured = source
        .replace("DatabaseAdapter::Sqlite", "DatabaseAdapter::Postgres")
        .replace("let tenancy =", "let mut tenancy =")
        .replace(
            "config.set(tenancy);",
            &format!(
                r#"
    use laravel::config::database::{{ConnectionConfig, PostgresOptions, SslMode}};
    // Synthetic fixture switches only; real deployments use protected config.
    let mode = std::env::var("INSTALL_FIXTURE_MODE").unwrap_or_default();
    let options = PostgresOptions::new()
        .host("127.0.0.1").port({port}).username("postgres")
        .password("fixture-admin").ssl_mode(SslMode::Disable);
    let tenant = ConnectionConfig::postgres(options.clone().database("scaffold56_tenant")
        .username("scaffold56_tenant_registry").password("fixture-tenant"));
    config.database.add_connection("writer", ConnectionConfig::postgres(options.clone()
        .database("scaffold56_central").username("scaffold56_writer").password("fixture-writer")));
    if mode == "valid" {{
        config.database.add_connection("central", ConnectionConfig::postgres(options.clone().database("scaffold56_central")));
        tenancy.database.central_connection = Some("central".into());
    }}
    tenancy.writer_connection = Some("writer".into());
    tenancy.protection_directory = std::env::current_dir().unwrap().join("protection");
    tenancy.reports.servers.push(("school".into(), tenant.clone()));
    let connection = match mode.as_str() {{
        "missing" => None,
        "collision" => Some(tenant),
        "invalid" => Some(ConnectionConfig::postgres(options.clone())),
        _ => None,
    }};
    tenancy.installation.connection = connection;
    tenancy.installation.install_uids = if mode == "denied" {{ vec![{uid} ^ 1] }} else {{ vec![{uid}] }};
    config.set(tenancy);
"#
            ),
        );
    fs::write(&path, &configured).unwrap();
    success(install(root));
    assert_eq!(fs::read_to_string(&path).unwrap(), configured);

    cargo(root, &["build", "--locked"]);
    let built = fixture_target().join("debug").join(format!(
        "tenancy-install-fixture{}",
        std::env::consts::EXE_SUFFIX
    ));
    let runner = root.join(built.file_name().unwrap());
    fs::copy(built, &runner).unwrap();
    let run = |mode: &str, command: &str| {
        let mut app = Command::new(&runner);
        app.args(command.split_whitespace())
            .current_dir(root)
            .env("INSTALL_FIXTURE_MODE", mode)
            .env("DB_CONNECTION", "postgres")
            .env_remove("DATABASE_URL");
        if mode != "missing" {
            app.env("DATABASE_URL", format!("postgres://postgres:fixture-admin@127.0.0.1:{port}/scaffold56_central?sslmode=disable"));
        }
        app.output().unwrap()
    };
    let exists = |database: &str| {
        sql(
            database,
            "SELECT count(*) FROM information_schema.tables WHERE table_schema='public' AND table_name='tenancy_fields'",
        )
    };
    assert!(success(run("valid", "list")).contains("tenancy:install"));
    for (mode, error) in [
        ("missing", "central connection"),
        ("denied", "install_uids"),
        ("collision", "invalid central connection"),
        ("invalid", "invalid central connection"),
    ] {
        let output = run(mode, "tenancy:install");
        assert!(!output.status.success());
        let message = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(message.contains(error), "{mode}: {message}");
        assert!(!message.contains("fixture-admin"));
    }
    assert_eq!(exists("scaffold56_central").trim(), "0");
    assert_eq!(exists("scaffold56_tenant").trim(), "0");
    let registry_tables = |database: &str| {
        sql(
            database,
            "SELECT count(*) FROM information_schema.tables WHERE table_schema='public' AND table_name IN ('tenancy_revisions','tenancy_domain_order','tenancy_meta')",
        )
    };
    assert_eq!(registry_tables("scaffold56_central").trim(), "0");
    success(run("valid", "migrate --database central --force"));
    success(run("valid", "migrate --database central --force"));
    assert_eq!(registry_tables("scaffold56_central").trim(), "3");
    assert_eq!(registry_tables("scaffold56_tenant").trim(), "0");
    assert_eq!(sql("scaffold56_central", "SELECT count(*) FROM migrations WHERE migration IN ('2027_01_02_145542_create_tenants_table','2027_01_02_145543_create_domains_table','2027_01_02_145544_create_tenancy_tables')").trim(), "3");
    assert_eq!(
        sql("scaffold56_central", "SELECT count(*) FROM tenancy_meta").trim(),
        "0"
    );
    sql(
        "scaffold56_central",
        "GRANT SELECT,INSERT ON tenants TO scaffold56_writer; GRANT SELECT,INSERT,UPDATE(tenant_id) ON domains TO scaffold56_writer; GRANT USAGE ON SEQUENCE domains_id_seq TO scaffold56_writer; GRANT SELECT, UPDATE(serial) ON tenancy_meta TO scaffold56_writer; GRANT SELECT,INSERT,UPDATE,DELETE ON tenancy_revisions,tenancy_domain_order,tenancy_native_leases,tenancy_native_pending,tenancy_native_maintenance,tenancy_native_receipts,tenancy_queue_dispatches,tenancy_queue_unique,tenancy_queue_steps,tenancy_sync_master,tenancy_sync_links,tenancy_sync_events,tenancy_sync_claims,tenancy_sync_failures TO scaffold56_writer",
    );
    let installed = run("valid", "tenancy:install");
    assert!(
        installed.status.success(),
        "initial install, protection created = {}, {}",
        root.join("protection").exists(),
        String::from_utf8_lossy(&installed.stderr)
    );
    // Exercise the actual published schema through NativeRegistry, not merely
    // a second copy of the same templates.
    let main = root.join("src/main.rs");
    let mut main_source = fs::read_to_string(&main).unwrap();
    main_source.push_str(&format!(
        r#"
#[cfg(test)]
#[tokio::test]
async fn opens_published_registry() -> laravel::Result<()> {{
    use laravel::config::database::{{ConnectionConfig, PostgresOptions, SslMode}};
    use stero_tenancy::{{Authority, TenantId, run_central, persistent_registry::{{TenantMetadata, native::StoreFormat}}}};
    let central = ConnectionConfig::postgres(PostgresOptions::new()
        .host("127.0.0.1").port({port}).username("postgres")
        .password("fixture-admin").database("scaffold56_central").ssl_mode(SslMode::Disable));
    let tenant = ConnectionConfig::postgres(PostgresOptions::new()
        .host("127.0.0.1").port({port}).username("scaffold56_tenant_registry")
        .password("fixture-tenant").database("scaffold56_tenant").ssl_mode(SslMode::Disable));
    let writer = ConnectionConfig::postgres(PostgresOptions::new()
        .host("127.0.0.1").port({port}).username("scaffold56_writer")
        .password("fixture-writer").database("scaffold56_central").ssl_mode(SslMode::Disable));
    let protection = stero_tenancy::persistent_registry::native::NativeProtection::load(&std::env::current_dir()?.join("protection"),Some(writer))?;
    let issuer = Authority::new();
    let verifier = issuer.verifier();
    run_central(issuer.grant_central()?, async {{
        let registry = StoreFormat::Admission.open(&protection,&verifier, &central, std::slice::from_ref(&tenant)).await?;
        let id = TenantId::parse_key::<laravel::str::Uuid>("971ad30f-2614-4ba6-adb3-84c50469babc")?;
        let record = registry.create(&id, &TenantMetadata::default()).await?;
        let record = registry.replace_domains(record.revision(), &["fixture.example.test"]).await?;
        let reopened = StoreFormat::Admission.open(&protection,&verifier, &central, std::slice::from_ref(&tenant)).await?;
        reopened.verify_current(record.revision()).await?;
        assert_eq!(reopened.resolve_domain("fixture.example.test").await?.unwrap().tenant_id(), &id);
        Ok::<_, laravel::Error>(())
    }}).await??;
    Ok(())
}}
"#
    ));
    fs::write(&main, main_source).unwrap();
    cargo(
        root,
        &["test", "--locked", "--bin", "tenancy-install-fixture"],
    );
    assert_eq!(
        sql("scaffold56_central", "SELECT count(*) FROM tenancy_meta").trim(),
        "1"
    );
    success(run("valid", "migrate --database central --force"));
    assert_eq!(
        sql("scaffold56_central", "SELECT count(*) FROM tenants").trim(),
        "1"
    );
    for _ in 0..2 {
        success(run("valid", "tenancy:install"));
    }
    assert_eq!(exists("scaffold56_central").trim(), "0");
    std::fs::rename(root.join("protection"), root.join("saved-protection")).unwrap();
    assert!(!run("valid", "tenancy:install").status.success());
    assert!(!root.join("protection").exists());
    assert_eq!(
        sql("scaffold56_central", "SELECT count(*) FROM tenants").trim(),
        "1"
    );
    assert_eq!(exists("scaffold56_tenant").trim(), "0");
    assert_eq!(
        sql("scaffold56_tenant", "SELECT marker FROM sentinel").trim(),
        "tenant"
    );
}

#[test]
fn fresh_laravel_builder_lists_commands_and_preserves_edits_on_retry() {
    let dir = fixture();
    let root = dir.path();
    let app = root.join("src/app.rs");
    let config = root.join("src/config/tenancy.rs");
    let provider = root.join("src/providers/tenant_service_provider.rs");
    fs::create_dir(root.join("src/config")).unwrap();
    fs::write(root.join("src/config/mod.rs"), "// other config\n").unwrap();
    fs::write(
        root.join("src/lib.rs"),
        r#"mod app; pub mod config; pub use app::configure;
#[cfg(test)]
mod tests {
    use laravel::{config::Env, config::database::ConnectionConfig, db::DatabaseManager,
        testing::{MakesConsoleRequests, MakesHttpRequests}};
    #[tokio::test]
    async fn existing_health_route_still_works() {
        super::configure().create().get("/up").await.assert_ok();
    }
    #[tokio::test]
    async fn ordinary_migrate_discovers_only_central_files() -> laravel::Result<()> {
        let app = super::configure()
            .replace_env(Env::from_iter([("APP_ENV", "testing")]))
            .with_config(|config, _| {
                let mut connection = ConnectionConfig::new("sqlite::memory:")
                    .initialize("PRAGMA foreign_keys = ON");
                connection.max_connections = 1;
                config.database.default = "central".into();
                config.database.connections.insert("central".into(), connection);
            })
            .create();
        app.boot().await?;
        let db = app.resolve::<DatabaseManager>().await.connection("central")?;
        assert!(!db.schema().has_table("tenancy_meta").await?);
        for _ in 0..2 {
            app.command("migrate").await.assert_successful();
        }
        for table in ["tenants","domains","tenancy_revisions", "tenancy_domain_order", "tenancy_meta"] {
            assert!(db.schema().has_table(table).await?);
        }
        assert_eq!(db.query("SELECT COUNT(*) FROM migrations").scalar::<i64>().await?, Some(3));
        assert_eq!(db.query("SELECT COUNT(*) FROM tenancy_meta").scalar::<i64>().await?, Some(0));
        assert!(!db.schema().has_table("tenancy_fields").await?);
        Ok(())
    }
}"#,
    )
    .unwrap();
    fs::write(
        root.join("src/main.rs"),
        "fn main() -> std::process::ExitCode { tenancy_install_fixture::configure().run() }",
    )
    .unwrap();
    fs::write(
        &app,
        r#"use laravel::{Application, foundation::ApplicationBuilder};

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_routing(|routing, _| { routing.health("/up"); })
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("build.rs"),
        r#"fn main() { println!("cargo::rerun-if-changed=database/migrations"); }"#,
    )
    .unwrap();
    cargo(root, &["generate-lockfile"]);
    let lock = fs::read(root.join("Cargo.lock")).unwrap();
    success(install(root));
    let registered = fs::read_to_string(&app).unwrap();
    assert_eq!(
        registered
            .matches("tenancy_provider::TenantServiceProvider")
            .count(),
        1
    );
    assert!(!registered.contains("TenancyConsoleProvider"));
    assert!(registered.contains("routing.health"));
    let generated = fs::read_to_string(&config).unwrap();
    assert!(generated.contains("TenancyConfig::uuid::<Tenant, Domain>(DatabaseAdapter::Sqlite)"));
    assert_eq!(generated.matches("config.set(").count(), 1);
    for internal in [
        "CentralTenancy",
        "Authority",
        "NativeDurable",
        "NativeStaging",
        "HostOwned",
        "Registry",
        "TenancyProfile",
    ] {
        assert!(!generated.contains(internal));
    }
    let published = [
        "src/models/tenant.rs",
        "src/models/domain.rs",
        "src/routes/tenant.rs",
        "database/migrations/2027_01_02_145542_create_tenants_table.rs",
        "database/migrations/2027_01_02_145543_create_domains_table.rs",
        "database/migrations/2027_01_02_145544_create_tenancy_tables.rs",
    ];
    for path in published {
        assert!(root.join(path).is_file());
    }
    assert!(root.join("database/migrations/tenant").is_dir());
    fs::write(
        root.join("database/migrations/tenant/0001_tenant_only.rs"),
        "compile_error!(\"central migration discovery must not include tenant migrations\");",
    )
    .unwrap();

    for pass in 0..2 {
        if pass == 1 {
            let edited = fs::read_to_string(&config).unwrap().replace(
                "config.set(tenancy)",
                "println!(\"edited config loaded\");\n    config.set(tenancy)",
            );
            fs::write(&config, &edited).unwrap();
            let edited_provider = fs::read_to_string(&provider).unwrap().replace(
                "providers.add(ConfiguredTenancyProvider::default());",
                "providers.add(ConfiguredTenancyProvider::default());\n        // Custom application provider hook",
            );
            fs::write(&provider, &edited_provider).unwrap();
            let edited_files = published.map(|path| {
                let path = root.join(path);
                let edited = format!(
                    "{}\n// application customization\n",
                    fs::read_to_string(&path).unwrap()
                );
                fs::write(&path, &edited).unwrap();
                (path, edited)
            });
            success(install(root));
            for (path, expected) in edited_files {
                assert_eq!(fs::read_to_string(path).unwrap(), expected);
            }
            assert_eq!(fs::read_to_string(&config).unwrap(), edited);
            assert_eq!(fs::read_to_string(&provider).unwrap(), edited_provider);
            assert_eq!(fs::read_to_string(&app).unwrap(), registered);
        }
        let list = cargo(root, &["run", "--locked", "--", "list"]);
        cargo(root, &["test", "--locked", "--lib"]);
        assert_eq!(list.matches("edited config loaded").count(), pass);
        let mut commands: Vec<_> = list
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .filter(|name| name.starts_with("tenancy:"))
            .collect();
        commands.sort_unstable();
        assert_eq!(
            commands,
            [
                "tenancy:fleet",
                "tenancy:fresh",
                "tenancy:install",
                "tenancy:list",
                "tenancy:make-migration",
                "tenancy:migrate",
                "tenancy:run",
                "tenancy:seed",
            ]
        );
    }
    assert_eq!(fs::read(root.join("Cargo.lock")).unwrap(), lock);
}

#[test]
fn minimal_host_keeps_existing_config_and_source_comments() {
    let dir = fixture();
    let root = dir.path();
    fs::create_dir(root.join("src/config")).unwrap();
    let config = root.join("src/config/tenancy.rs");
    let custom = "pub fn configure(_: &mut laravel::config::Config, _: &laravel::config::Env) {}";
    fs::write(&config, custom).unwrap();
    let source = MAIN.replace("Application::configure().create()", "Application::configure()
        .with_providers(|providers| { providers.add(stero_tenancy::provider::TenancyConsoleProvider::default()); })
        .with_config(tenancy_config::configure)
        .create()");
    let source = format!("{source}\n#[path = \"config/tenancy.rs\"]\nmod tenancy_config;\n");
    fs::write(root.join("src/main.rs"), source).unwrap();
    let list_before = cargo(root, &["run", "--", "list"]);
    success(install(root));
    success(install(root));
    assert_eq!(fs::read_to_string(&config).unwrap(), custom);
    let source = fs::read_to_string(root.join("src/main.rs")).unwrap();
    assert!(source.contains("// Application::configure() in a comment must stay intact."));
    assert_eq!(source.matches("TenancyConsoleProvider").count(), 0);
    assert_eq!(
        source
            .matches("tenancy_provider::TenantServiceProvider")
            .count(),
        1
    );
    assert_eq!(source.matches(".with_config(").count(), 1);
    let output = Command::new(env!("CARGO"))
        .args(["run", "--locked", "--", "list"])
        .current_dir(root)
        .env("CARGO_TARGET_DIR", fixture_target())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing TenancyConfig"));
    fs::write(&config, include_str!("../../templates/tenancy.rs")).unwrap();
    let list = cargo(root, &["run", "--", "list"]);
    assert_eq!(list, list_before);
    assert_eq!(
        list.lines()
            .filter(|line| line.trim_start().starts_with("tenancy:run"))
            .count(),
        1
    );
}

#[test]
fn refuses_modified_or_ambiguous_legacy_registration_before_writing() {
    let dir = fixture();
    let root = dir.path();
    let main = root.join("src/main.rs");
    for callback in [
        "|p| { p.add(stero_tenancy::provider::TenancyConsoleProvider::default()); }",
        "|providers| { providers.add(stero_tenancy::provider::TenancyConsoleProvider::default().with_schema(issuer, store)); }",
        "|p| { let existing = stero_tenancy::provider::TenancyConsoleProvider::default(); p.add(existing); }",
        "|p| { type Existing = stero_tenancy::provider::TenancyConsoleProvider; p.add(Existing::default()); }",
    ] {
        let source = MAIN.replace(
            "Application::configure().create()",
            &format!("Application::configure().with_providers({callback}).create()"),
        );
        fs::write(&main, &source).unwrap();
        let result = install(root);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("ownership"));
        assert_eq!(fs::read_to_string(&main).unwrap(), source);
        assert!(!root.join("src/config").exists());
        assert!(!root.join("src/providers").exists());
    }
}

#[test]
fn incompatible_existing_provider_is_never_overwritten() {
    let dir = fixture();
    let root = dir.path();
    let main = root.join("src/main.rs");
    let path = root.join("src/providers/tenant_service_provider.rs");
    fs::create_dir(root.join("src/providers")).unwrap();
    fs::write(&path, "// unrelated user code").unwrap();
    let result = install(root);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("tenant_service_provider.rs"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "// unrelated user code");
    assert_eq!(fs::read_to_string(&main).unwrap(), MAIN);
    assert!(!root.join("src/config").exists());
}

#[test]
fn refuses_legacy_migration_locations_before_publishing() {
    for relative in [
        "database/tenancy_migrations/central",
        "database/tenant_migrations",
    ] {
        let dir = fixture();
        let root = dir.path();
        let old = root.join(relative);
        fs::create_dir_all(&old).unwrap();
        let migration = old.join("0001_create_tenants.rs");
        fs::write(&migration, "// existing migration history").unwrap();
        let result = install(root);
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("legacy tenancy migration layout")
        );
        assert_eq!(
            fs::read_to_string(&migration).unwrap(),
            "// existing migration history"
        );
        assert_eq!(fs::read_to_string(root.join("src/main.rs")).unwrap(), MAIN);
        assert!(!root.join("src/config").exists());
        assert!(!root.join("database/migrations").exists());
    }
}

#[test]
fn publishes_only_auth_copies_safely() {
    let dir = feature_fixture("");
    let root = dir.path();
    let central = root.join("database/migrations");
    fs::create_dir_all(&central).unwrap();
    fs::write(
        root.join(".env"),
        "TENANCY_MIGRATIONS_PATH=database/schools",
    )
    .unwrap();
    let name = "0001_01_01_000000_create_users_table.rs";
    for (file, table) in [
        (name, "users"),
        ("0001_01_01_000001_create_sessions_table.rs", "sessions"),
        ("0001_01_01_000002_create_jobs_table.rs", "jobs"),
        ("2099_01_01_000000_create_users_table.rs", "unrelated users"),
    ] {
        fs::write(central.join(file), format!("// {table}")).unwrap();
    }
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    success(
        Command::new(env!("CARGO_BIN_EXE_stero-tenancy"))
            .arg("tenancy:install")
            .arg(root)
            .args(["--driver", "sqlite", "--yes"])
            .output()
            .unwrap(),
    );
    assert_ne!(
        fs::read_to_string(root.join("Cargo.toml")).unwrap(),
        manifest
    );
    assert!(root.join("Cargo.lock").is_file());
    success(install(root));
    let tenant = root.join("database/schools");
    let mut names: Vec<_> = fs::read_dir(&tenant)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, [name, "0001_01_01_000001_create_sessions_table.rs"]);
    assert_eq!(
        fs::read(central.join(name)).unwrap(),
        fs::read(tenant.join(name)).unwrap()
    );
    fs::write(tenant.join(name), "// edited").unwrap();
    let result = install(root);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("auth migration conflict"));
    assert_eq!(fs::read_to_string(tenant.join(name)).unwrap(), "// edited");
    assert_eq!(fs::read_to_string(central.join(name)).unwrap(), "// users");
}

#[test]
fn rejects_reserved_tenant_paths_before_publication() {
    let dir = fixture();
    let root = dir.path();
    for path in [
        "database/tenant_migrations",
        "database/tenancy_migrations/schools",
    ] {
        fs::write(root.join(".env"), format!("TENANCY_MIGRATIONS_PATH={path}")).unwrap();
        let result = install(root);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("TENANCY_MIGRATIONS_PATH"));
        assert!(!root.join("database").exists());
    }
}

#[test]
fn refuses_to_republish_numbered_migrations() {
    for file in [
        "0001_create_tenants.rs",
        "0002_create_domains.rs",
        "0003_create_tenancy.rs",
    ] {
        let dir = fixture();
        let root = dir.path();
        let central = root.join("database/migrations");
        fs::create_dir_all(&central).unwrap();
        fs::write(central.join(file), "// applied").unwrap();
        let result = install(root);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("numbered tenancy migration"));
        assert_eq!(
            fs::read_to_string(central.join(file)).unwrap(),
            "// applied"
        );
        assert_eq!(fs::read_dir(&central).unwrap().count(), 1);
    }
}

#[test]
fn refuses_relocated_or_conflicting_migration_without_other_writes() {
    let dir = fixture();
    let root = dir.path();
    let central = root.join("database/migrations");
    fs::create_dir_all(&central).unwrap();
    let legacy = central.join("2027_01_02_145542_create_tenants_table.rs");
    let original = r#"use laravel::db::Connection;
pub async fn migrate(db: &Connection) -> laravel::Result<()> {
    db.schema().create("tenancy_native_tenants", |table| {
        table.string("identity_hash").primary();
    }).await
}"#;
    fs::write(&legacy, original).unwrap();
    let result = install(root);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("existing migration differs"));
    assert_eq!(fs::read_to_string(&legacy).unwrap(), original);
    assert_eq!(fs::read_to_string(root.join("src/main.rs")).unwrap(), MAIN);
    assert!(!root.join("src/config").exists());
    assert!(
        !central
            .join("2027_01_02_145543_create_domains_table.rs")
            .exists()
    );
    assert!(!central.join("tenant").exists());
}

#[test]
fn incompatible_config_is_preserved_and_reported_before_editing_the_app() {
    let dir = fixture();
    let root = dir.path();
    fs::create_dir(root.join("src/config")).unwrap();
    let config = root.join("src/config/tenancy.rs");
    for source in ["// custom config", "pub fn configure(_: u8, _: u8) {}"] {
        fs::write(&config, source).unwrap();
        let result = install(root);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("tenancy.rs"));
        assert_eq!(fs::read_to_string(&config).unwrap(), source);
        assert_eq!(fs::read_to_string(root.join("src/main.rs")).unwrap(), MAIN);
    }
}

#[test]
fn unrelated_tenancy_callback_does_not_replace_the_managed_callback() {
    let dir = fixture();
    let root = dir.path();
    let main = root.join("src/main.rs");
    let source = MAIN.replace(
        "Application::configure().create()",
        "Application::configure().with_config(tenancy::configure).create()",
    );
    fs::write(&main, format!("{source}\nmod tenancy {{ pub fn configure(_: &mut laravel::config::Config, _: &laravel::config::Env) {{}} }}\n")).unwrap();
    success(install(root));
    let updated = fs::read_to_string(&main).unwrap();
    assert_eq!(
        updated.matches(".with_config(tenancy::configure)").count(),
        1
    );
    assert_eq!(
        updated
            .matches(".with_config(tenancy_config::configure)")
            .count(),
        1
    );
    assert!(root.join("src/config/tenancy.rs").is_file());
    success(install(root));
    assert_eq!(fs::read_to_string(main).unwrap(), updated);
}

#[cfg(unix)]
#[test]
fn does_not_write_through_a_config_directory_symlink() {
    let dir = fixture();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::os::unix::fs::symlink(outside.path(), root.join("src/config")).unwrap();
    assert!(!install(root).status.success());
    assert!(!outside.path().join("tenancy.rs").exists());
    assert_eq!(fs::read_to_string(root.join("src/main.rs")).unwrap(), MAIN);
}

#[test]
fn rejects_unknown_layout_and_obstructed_paths_without_changing_source() {
    let dir = fixture();
    let root = dir.path();
    let main = root.join("src/main.rs");
    fs::write(&main, "fn main() { /* Application::configure() */ }").unwrap();
    let result = install(root);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("unsupported layout"));
    assert!(!root.join("src/config").exists());
    fs::write(&main, MAIN).unwrap();
    fs::write(root.join("src/config"), "keep").unwrap();
    let result = install(root);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("src/config"));
    assert_eq!(fs::read_to_string(main).unwrap(), MAIN);
    assert_eq!(fs::read_to_string(root.join("src/config")).unwrap(), "keep");
}

fn published(engine: &str) {
    let dir = fixture();
    let root = dir.path();
    let manifest = root.join("Cargo.toml");
    let features = match engine {
        "sqlite" => "default = [\"sqlite\"]",
        "postgres" => "default = [\"postgres\"]",
        "mysql" | "mariadb" => "default = [\"mysql\"]",
        _ => unreachable!(),
    };
    let mut source = fs::read_to_string(&manifest).unwrap();
    source.push_str(&format!("\n[features]\n{features}\nsqlite = [\"stero-tenancy/sqlite\"]\npostgres = [\"stero-tenancy/postgres\"]\nmysql = [\"stero-tenancy/mysql\"]\n"));
    fs::write(manifest, source).unwrap();
    for _ in 0..2 {
        success(install(root));
    }
    fs::write(
        root.join("database/migrations/tenant/0001_only.rs"),
        "compile_error!(\"central migration discovery crossed into tenant migrations\");",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        include_str!("support/published.rs"),
    )
    .unwrap();
    fs::write(
        root.join("src/grants.rs"),
        include_str!("../../tests/support/native_writer.rs"),
    )
    .unwrap();
    fs::write(root.join("src/driver"), engine).unwrap();
    cargo(root, &["generate-lockfile"]);
    let output = cargo(root, &["test", "--locked", "--lib", "--", "--show-output"]);
    assert!(output.contains("1 passed"));
}

#[test]
fn published_sqlite_v4() {
    published("sqlite");
}

#[test]
#[ignore = "requires a fresh loopback PostgreSQL tenancy_native_published"]
fn published_postgres_v4() {
    published("postgres");
}

#[test]
#[ignore = "requires a fresh loopback MySQL tenancy_native_published"]
fn published_mysql_v4() {
    published("mysql");
}

#[test]
#[ignore = "requires a fresh loopback MariaDB tenancy_native_published"]
fn published_mariadb_v4() {
    published("mariadb");
}
