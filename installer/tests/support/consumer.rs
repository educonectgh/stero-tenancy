use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn legacy_tenant_files_stop_publication_before_writes() {
    let dir = fixture();
    let root = dir.path();
    let old = root.join("database/tenant_migrations");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("existing.rs"), "// existing").unwrap();
    assert!(!install(root).status.success());
    assert_eq!(fs::read_to_string(root.join("src/main.rs")).unwrap(), MAIN);
    assert!(!root.join("src/config/tenancy.rs").exists());
    assert!(!root.join("database/migrations/tenant").exists());
    assert_eq!(
        fs::read_to_string(old.join("existing.rs")).unwrap(),
        "// existing"
    );
}

fn schema_test(root: &Path) -> bool {
    root.join("src/lib.rs").exists()
        && std::env::var("TENANCY_DRIVER").as_deref() == Ok("postgres")
        && std::env::var("TENANCY_ISOLATION").as_deref() == Ok("schema")
}

// Separate artifacts for hosts that share the target directory.
fn fixture_name(root: &Path) -> String {
    if !root.join("src/lib.rs").exists() {
        return "tenancy-install-fixture".into();
    }
    let driver = std::env::var("TENANCY_DRIVER").unwrap();
    assert!(matches!(
        driver.as_str(),
        "sqlite" | "mysql" | "mariadb" | "postgres"
    ));
    let suffix = if schema_test(root) { "-schema" } else { "" };
    format!("laravel-rust-skeleton-{driver}{suffix}")
}
fn configure_schools(root: &Path) {
    let private = root.join("private");
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    for name in ["db", "disk"] {
        fs::create_dir(private.join(name)).unwrap();
    }
    let central = private.join("central.sqlite");
    fs::write(&central, []).unwrap();
    fs::set_permissions(&central, fs::Permissions::from_mode(0o600)).unwrap();
    let uid: u32 = success(Command::new("id").arg("-u").output().unwrap())
        .trim()
        .parse()
        .unwrap();
    let mut schools =
        include_str!("schools.rs").replace("UID: u32 = 0", &format!("UID: u32 = {uid}"));
    if !root.join("src/lib.rs").exists() {
        schools = schools.replace(
            "let app = crate::configure().create();",
            "let app = crate::fixture();",
        );
    }
    fs::write(root.join("src/schools.rs"), schools).unwrap();
    let main = if root.join("src/lib.rs").exists() {
        root.join("src/lib.rs")
    } else {
        root.join("src/main.rs")
    };
    let mut servers = include_str!("servers.rs").to_owned();
    if schema_test(root) {
        servers.push_str(include_str!("schema.rs"));
    }
    fs::write(root.join("src/servers.rs"), servers).unwrap();
    fs::write(
        root.join("src/application.rs"),
        if root.join("src/lib.rs").exists() {
            include_str!("application.rs")
        } else {
            ""
        },
    )
    .unwrap();
    fs::write(
        root.join("src/writer_grants.rs"),
        include_str!("../../../tests/support/native_writer.rs"),
    )
    .unwrap();
    let entry = fs::read_to_string(&main).unwrap()
        + "\nmod schools;\n#[cfg(all(test, feature = \"servers\"))] mod writer_grants;\n";
    fs::write(&main, &entry).unwrap();
    let provider = root.join("src/providers/tenant_service_provider.rs");
    let config = root.join("src/config/tenancy.rs");
    let mut custom = fs::read_to_string(&provider).unwrap();
    let settings = fs::read_to_string(&config)
        .unwrap()
        .replace("let tenancy =", "let mut tenancy =")
        .replace(
            "config.set(tenancy);",
            "crate::schools::configure(config, &mut tenancy); config.set(tenancy);",
        );
    assert!(!root.join("src/config/tenancy_setup.rs").exists());
    assert!(custom.contains("pub mod setup {"));
    // The queue file is absent until the service test provisions it.
    // Database-only commands must still run through the generated provider.
    assert_eq!(custom.matches("Ok(Default::default())").count(), 1);
    custom = custom.replace("Ok(Default::default())", "crate::schools::service_inputs()");
    fs::write(&provider, &custom).unwrap();
    fs::write(&config, &settings).unwrap();
    fs::write(
        root.join("database/migrations/tenant/0001_records.rs"),
        r#"pub async fn migrate(tx: &mut laravel::db::Transaction<'_>) -> laravel::Result<()> {
            tx.query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT)").statement().await?;
            tx.query("INSERT INTO records VALUES (1, 'school-a-only')").statement().await?;
            Ok(())
        }"#,
    )
    .unwrap();
    success(install(root));
    assert_eq!(fs::read_to_string(&main).unwrap(), entry);
    assert_eq!(fs::read_to_string(config).unwrap(), settings);
    assert_eq!(fs::read_to_string(provider).unwrap(), custom);
    if !root.join("src/lib.rs").exists() {
        // The fixture owns its own builder. Add it after checking that the
        // actual application entry point is safe to reinstall.
        fs::write(
            main,
            entry + "\n#[cfg(test)] fn fixture() -> Application { Application::configure()\
                    .with_config(tenancy_config::configure)\
                    .with_providers(|providers| { providers.add(tenancy_provider::TenantServiceProvider); })\
                    .create() }\n",
        ).unwrap();
    }
}

#[test]
fn fresh_sqlite_consumer_runs_one_tenant_through_the_generated_provider() {
    let dir = fixture();
    let root = dir.path();
    let manifest = root.join("Cargo.toml");
    let dependencies = r#"[features]
servers = []
[dependencies]
tokio = {version = "1", features = ["macros", "rt"]}
sha2 = "=0.11.3"
rustix = { version = "=1.1.6", features = ["process"] }"#;
    let host = fs::read_to_string(&manifest)
        .unwrap()
        .replace("[dependencies]", dependencies);
    fs::write(manifest, host).unwrap();
    let main = MAIN.replace(
        "Application::configure().create()",
        "Application::configure().with_migrations(central_files()).create()",
    );
    fs::write(
        root.join("src/main.rs"),
        main + "\nlaravel::db::migrations!(fn central_files = \"database/migrations\");\n",
    )
    .unwrap();
    exercise(root, false);
}

#[test]
#[ignore = "requires a clean skeleton from the pinned Laravel Rust release and disposable databases"]
fn laravel_scaffold() {
    let source = fs::canonicalize(std::env::var_os("TENANCY_SCAFFOLD").unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    success(
        Command::new("cp")
            .arg("-R")
            .arg(source.join("."))
            .arg(root)
            .output()
            .unwrap(),
    );
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = root.join("Cargo.toml");
    let server = std::env::var("TENANCY_DRIVER").unwrap() != "sqlite";
    // Start with exactly the default dependency a developer adds. Do not
    // introduce the school fixture or either package server feature yet.
    let host = fs::read_to_string(&manifest).unwrap().replace(
        "[dependencies]",
        &format!("[dependencies]\nstero-tenancy = {{ path = {package:?} }}"),
    );
    fs::write(
        manifest,
        host.replacen("laravel-rust-skeleton", &fixture_name(root), 1),
    )
    .unwrap();
    exercise(root, server);
}

fn exercise(root: &Path, server: bool) {
    cargo(root, &["generate-lockfile"]);
    if root.join("src/lib.rs").exists() {
        let driver = std::env::var("TENANCY_DRIVER").unwrap();
        let url = if server {
            format!("{driver}://fixture@127.0.0.1/school75_central?sslmode=disable")
        } else {
            format!("sqlite://{}", root.join("central.sqlite").display())
        };
        fs::write(root.join(".env"),format!("DB_CONNECTION={driver}\nDATABASE_URL={url}\nCACHE_STORE=database\nSESSION_DRIVER=database\nQUEUE_CONNECTION=database\nFILESYSTEM_DISK=local\n")).unwrap();
        success(
            Command::new(env!("CARGO_BIN_EXE_stero-tenancy"))
                .arg("tenancy:install")
                .arg(root)
                .args([
                    "--non-interactive",
                    "--yes",
                    "--isolation",
                    if schema_test(root) {
                        "schema"
                    } else {
                        "dedicated"
                    },
                    "--central",
                    "central.test",
                    "--agents",
                    "codex,claude",
                ])
                .output()
                .unwrap(),
        );
        success(
            Command::new(env!("CARGO_BIN_EXE_stero-tenancy"))
                .arg("tenancy:skills")
                .arg(root)
                .arg("--check")
                .output()
                .unwrap(),
        );
        assert!(
            root.join(".agents/skills/tenancy-feedback/SKILL.md")
                .is_file()
        );
        let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        let package = manifest
            .lines()
            .find(|line| line.starts_with("stero-tenancy ="))
            .unwrap();
        assert_eq!(package.contains("\"postgres\""), driver == "postgres");
        assert_eq!(
            package.contains("\"mysql\""),
            matches!(driver.as_str(), "mysql" | "mariadb")
        );
        let config = fs::read_to_string(root.join("src/config/tenancy.rs")).unwrap();
        let adapter = match driver.as_str() {
            "postgres" => "Postgres",
            "mysql" => "MySql",
            "mariadb" => "MariaDb",
            "sqlite" => "Sqlite",
            _ => unreachable!(),
        };
        assert_eq!(
            config
                .matches(&format!("DatabaseAdapter::{adapter}"))
                .count(),
            2
        );
        assert!(config.contains("configure_services(config, &mut tenancy)"));
        assert!(!root.join("src/config/tenancy_setup.rs").exists());
        let central = root.join("database/migrations");
        let tenant = central.join("tenant");
        assert_eq!(fs::read_dir(&tenant).unwrap().count(), 2);
        for name in [
            "0001_01_01_000000_create_users_table.rs",
            "0001_01_01_000001_create_sessions_table.rs",
        ] {
            assert_eq!(
                fs::read(central.join(name)).unwrap(),
                fs::read(tenant.join(name)).unwrap()
            );
        }
        assert!(!root.join("src/schools.rs").exists());
    } else {
        fs::write(
            root.join(".env"),
            format!(
                "DB_CONNECTION=sqlite\nDATABASE_URL=sqlite://{}\n",
                root.join("central.sqlite").display()
            ),
        )
        .unwrap();
        success(
            Command::new(env!("CARGO_BIN_EXE_stero-tenancy"))
                .arg("tenancy:install")
                .arg(root)
                .args([
                    "--yes",
                    "--driver",
                    "sqlite",
                    "--services",
                    "cache,queue",
                    "--agents",
                    "none",
                ])
                .output()
                .unwrap(),
        );
    }
    let build = || {
        cargo(root, &["build", "--locked"]);
        let bin = fixture_name(root);
        let path = super::fixture_target().join("debug").join(bin);
        fs::copy(path, root.join("artisan")).unwrap();
    };
    let run = |args: &[&str]| {
        Command::new(root.join("artisan"))
            .args(args)
            .current_dir(root)
            .output()
            .unwrap()
    };
    build();
    let standalone = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stero-tenancy"))
            .args(args)
            .current_dir(root)
            .env("CARGO_TARGET_DIR", super::fixture_target())
            .output()
            .unwrap()
    };
    let commands = success(standalone(&["list"]));
    assert!(commands.contains("tenancy:skills") && commands.contains("tenancy:migrate"));
    assert_eq!(
        success(standalone(&["-n", "tenancy:fleet", "--help"])),
        // The fixture copies the app to "artisan". Cargo runs its manifest name.
        success(run(&["-n", "tenancy:fleet", "--help"])).replace(
            "Usage: artisan ",
            &format!("Usage: {} ", fixture_name(root))
        )
    );
    let list = success(run(&["list"]));
    assert!(list.contains("tenancy:migrate"));
    assert!(!list.contains("tenancy:rollback"));
    success(run(&[
        "tenancy:make-migration",
        "create_audit_log_table",
        "--model",
    ]));
    assert!(root.join("src/models/audit_log.rs").is_file());
    let tenant = root.join("database/migrations/tenant");
    let migration = fs::read_dir(&tenant)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.to_string_lossy()
                .ends_with("_create_audit_log_table.rs")
        })
        .unwrap();
    assert!(
        !root
            .join("database/migrations")
            .join(migration.file_name().unwrap())
            .exists()
    );
    let unavailable = run(&["tenancy:migrate", "--all"]);
    assert!(!unavailable.status.success());
    let error = String::from_utf8_lossy(&unavailable.stderr);
    assert!(
        error.contains(if schema_test(root) {
            "Register .fleet"
        } else if server {
            "writer_connection"
        } else {
            "protection_directory"
        }),
        "{error}"
    );
    for name in [
        "tenancy:list",
        "tenancy:migrate",
        "tenancy:fresh",
        "tenancy:seed",
    ] {
        let help = success(run(&[name, "--help"]));
        assert!(help.contains("--tenant") && help.contains("--all"));
        assert!(!help.contains("--central"));
    }
    assert!(!root.join("private").exists());
    assert!(!root.join("storage/tenancy").exists());
    if root.join("src/lib.rs").exists() {
        assert!(!run(&["tenancy:install"]).status.success());
        assert!(!root.join("storage/tenancy").exists());
        // Only the synthetic operator module imports both server APIs.
        let manifest = root.join("Cargo.toml");
        let default = if server { r#""servers""# } else { "" };
        let host = fs::read_to_string(&manifest).unwrap().replace(
            "[dependencies]",
            &format!(
                r#"[features]
default = [{default}]
servers = ["stero-tenancy/postgres", "stero-tenancy/mysql"]
[dependencies]
tower = {{ version = "0.5", features = ["util"] }}
sha2 = "=0.11.3"
rustix = {{ version = "=1.1.6", features = ["process"] }}"#
            ),
        );
        fs::write(manifest, host).unwrap();
        cargo(root, &["generate-lockfile"]);
    }
    fs::write(
        root.join("database/migrations/0000_central.rs"),
        r#"pub async fn migrate(tx: &mut laravel::db::Transaction<'_>) -> laravel::Result<()> {
            tx.query("CREATE TABLE central_only (id INTEGER PRIMARY KEY)").statement().await?;
            Ok(())
        }"#,
    )
    .unwrap();
    configure_schools(root);
    build();
    // Execute every stage in a fresh process using one matching test build.
    let mut args = vec![
        "test",
        "--locked",
        "--no-run",
        "--message-format=json-render-diagnostics",
    ];
    if root.join("src/lib.rs").exists() {
        args.push("--lib");
    }
    let output = cargo(root, &args);
    let artifact = output
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|v| v["profile"]["test"] == true && v["executable"].is_string())
        .expect("Missing host tests");
    let runner = root.join("fixture-tests");
    fs::copy(artifact["executable"].as_str().unwrap(), &runner).unwrap();
    let test = |name: &str| {
        let output = success(
            Command::new(&runner)
                .arg(name)
                // The unoptimized HTTP and job futures need more than the
                // default test-thread stack with both server drivers enabled.
                .env("RUST_MIN_STACK", "8388608")
                .current_dir(root)
                .output()
                .unwrap(),
        );
        assert!(output.contains("1 passed"), "{output}");
    };
    test("prepare_schools");
    success(run(&["list"]));
    let central = root.join("private/central.sqlite");
    if !server {
        assert_eq!(fs::metadata(central).unwrap().len(), 0);
    } else {
        test("before_migrations");
    }
    let protection = root.join("private/protection");
    let install = || run(&["tenancy:install"]);
    let missing = install();
    let forwarded = standalone(&["tenancy:install", "--app"]);
    assert_eq!(forwarded.status.code(), missing.status.code());
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("migrate --database central"));
    assert!(forwarded.stderr.ends_with(&missing.stderr));
    assert!(!protection.exists());
    for pass in 0..2 {
        success(run(&["migrate", "--database", "central", "--force"]));
        if pass == 0 {
            test("after_central_migration");
        }
    }
    assert!(!run(&["tenancy:list", "--all"]).status.success());
    #[cfg(unix)]
    if server {
        if std::env::var("TENANCY_DRIVER").as_deref() == Ok("postgres") {
            let denied = install();
            assert!(!denied.status.success());
            assert!(String::from_utf8_lossy(&denied.stderr).contains("writer_connection"));
            assert!(!protection.exists());
        }
        test("grant_writer");
    }
    // An interruption after directory creation must not authorize a retry.
    fs::create_dir(&protection).unwrap();
    assert!(!install().status.success());
    assert!(!protection.join("state").exists());
    fs::remove_dir(&protection).unwrap();
    success(standalone(&["tenancy:install", "--app"]));
    let state = protection.join("state");
    let evidence = fs::read(&state).unwrap();
    success(install());
    assert_eq!(fs::read(&state).unwrap(), evidence);
    if schema_test(root) {
        test("schema_schools");
        return;
    }
    test("create_schools");
    if root.join("src/lib.rs").exists() {
        // The minimal fixture adds a second, test-only provider registration.
        // Exercise source reinstallation on the real application entry point.
        let enrolled = fs::read(&state).unwrap();
        success(super::install(root));
        assert_eq!(fs::read(&state).unwrap(), enrolled);
    }
    success(standalone(&["tenancy:migrate", "--help"]));
    if server {
        let marker = root.join("private/overlap");
        fs::write(&marker, []).unwrap();
        let conflict = run(&["tenancy:migrate", "--preview"]);
        assert!(!conflict.status.success());
        assert!(String::from_utf8_lossy(&conflict.stderr).contains("migrations.targets"));
        fs::remove_file(marker).unwrap();
    }
    let single = root.join("private/preview-single");
    fs::write(&single, []).unwrap();
    let preview = success(standalone(&["tenancy:migrate", "--preview"]));
    assert!(preview.contains("changes"));
    assert!(!run(&["tenancy:migrate"]).status.success());
    fs::remove_file(single).unwrap();
    let listed = success(run(&["tenancy:list", "--all"]));
    let ids: Vec<_> = listed
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|id| id.starts_with("key:"))
        .collect();
    assert_eq!(ids.len(), 2);
    let denied = standalone(&["tenancy:migrate", "--tenant", ids[1], "--preview"]);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("preview_uids"));
    let implicit = run(&["tenancy:migrate"]);
    let forwarded = standalone(&["tenancy:migrate"]);
    assert_eq!(implicit.status.code(), forwarded.status.code());
    assert!(forwarded.stderr.ends_with(&implicit.stderr));
    let explicit = run(&["tenancy:migrate", "--all"]);
    assert!(!explicit.status.success());
    assert_eq!(implicit.status.code(), explicit.status.code());
    assert_eq!(implicit.stderr, explicit.stderr);
    assert!(
        !run(&["tenancy:fresh", "--tenant", ids[0], "--preview"])
            .status
            .success()
    );
    success(standalone(&[
        "tenancy:migrate",
        "--tenant",
        ids[0],
        "--preview",
    ]));
    test("preview_left_tenants_untouched");
    let changes = if root.join("src/lib.rs").exists() {
        4
    } else {
        2
    };
    for count in [changes, 0] {
        let output = success(run(&["tenancy:migrate", "--tenant", ids[0]]));
        assert!(output.contains(&format!("{count} changes")));
    }
    if server {
        test("enable_report");
    }
    let report = |id: &str| run(&["tenancy:run", "--tenant", id, "--", "school:report"]);
    assert!(success(report("00000000-0000-4000-8000-000000000001")).contains("school-a-only"));
    assert!(
        !report("00000000-0000-4000-8000-000000000002")
            .status
            .success()
    );
    test("verify_schools");
    if !server && !root.join("src/lib.rs").exists() {
        let nested = success(standalone(&[
            "tenancy:run",
            "--tenant",
            "00000000-0000-4000-8000-000000000001",
            "--",
            "school:report",
        ]));
        assert!(nested.contains("school-a-only"));
        test("prepare_partial_fixture");
        let partial = standalone(&["tenancy:migrate"]);
        let output = String::from_utf8_lossy(&partial.stdout);
        assert_eq!(partial.status.code(), Some(1), "{output}");
        assert!(
            output.contains("0 changes") && output.contains("migration failed"),
            "{output} {}",
            String::from_utf8_lossy(&partial.stderr)
        );
    }
    if root.join("src/lib.rs").exists() {
        test("installed_service_inputs");
        test("generated_welcome");
        test("school_http_and_jobs");
        assert!(
            !report("00000000-0000-4000-8000-000000000001")
                .status
                .success()
        );
        test("resume_school");
        success(report("00000000-0000-4000-8000-000000000001"));
    }
    let evidence = fs::read(&state).unwrap();
    success(install());
    assert_eq!(fs::read(&state).unwrap(), evidence);
    fs::rename(&protection, root.join("private/saved")).unwrap();
    assert!(!install().status.success());
    assert!(!protection.exists());
    assert_eq!(
        fs::read(root.join("private/saved/state")).unwrap(),
        evidence
    );
}
