use super::*;

fn run(root: &Path, command: &str, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_stero-tenancy"));
    for k in [
        "DB_CONNECTION",
        "DATABASE_URL",
        "APP_URL",
        "CACHE_STORE",
        "SESSION_DRIVER",
        "FILESYSTEM_DISK",
        "QUEUE_CONNECTION",
    ] {
        cmd.env_remove(k);
    }
    cmd.arg(command).arg(root).args(args).output().unwrap()
}
fn apply(root: &Path, args: &[&str]) -> Output {
    run(root, "tenancy:install", args)
}
fn skills(root: &Path, args: &[&str]) -> Output {
    run(root, "tenancy:skills", args)
}
#[test]
fn refuses_unsafe_choices_without_modifying_the_host() {
    let dir = fixture();
    let root = dir.path();
    let manifest = fs::read(root.join("Cargo.toml")).unwrap();
    for args in [
        &["--non-interactive", "--yes"][..],
        &["--driver", "mysql", "--isolation", "schema", "--yes"],
        &["--driver", "postgres", "--isolation", "shared", "--yes"],
        &[
            "--driver",
            "sqlite",
            "--id",
            "custom",
            "--factory",
            "crate::bad();",
            "--yes",
        ],
        &[
            "--driver",
            "sqlite",
            "--id",
            "custom",
            "--prefix",
            "../secret",
            "--yes",
        ],
        &[
            "--driver", "sqlite", "--id", "hex", "--length", "19", "--yes",
        ],
        &[
            "--driver",
            "sqlite",
            "--extension",
            "broken=src/../secret.rs",
            "--yes",
        ],
        &[
            "--driver",
            "sqlite",
            "--services",
            "none",
            "--provisioning",
            "background",
            "--yes",
        ],
        &["--driver", "sqlite", "--non-interactive"],
    ] {
        assert!(!apply(root, args).status.success(), "{args:?}")
    }
    for header in [
        "x-tenant_id",
        "x-original-host",
        "x-original-url",
        "X-Rewrite-URL",
        "x-forwarded-for",
        "x-account",
    ] {
        assert!(
            !apply(
                root,
                &[
                    "--driver",
                    "sqlite",
                    "--yes",
                    "--identification",
                    "header",
                    "--central",
                    "central.test",
                    "--header",
                    header
                ]
            )
            .status
            .success(),
            "{header}"
        );
    }
    success(apply(
        root,
        &[
            "--driver",
            "sqlite",
            "--dry-run",
            "--identification",
            "header",
            "--central",
            "central.test",
            "--header",
            "X-School-Id",
        ],
    ));
    fs::write(
        root.join(".env"),
        "DB_CONNECTION=pgsql\nDATABASE_URL=mysql://user:secret@example.test/sample\n",
    )
    .unwrap();
    let result = apply(root, &["--yes"]);
    assert!(
        !result.status.success() && !String::from_utf8_lossy(&result.stderr).contains("secret")
    );
    fs::write(root.join(".env"), "DB_CONNECTION=pgsql\n").unwrap();
    assert!(
        !apply(root, &["--driver", "mysql", "--yes"])
            .status
            .success()
    );
    let preview = success(apply(root, &["--dry-run", "--isolation", "schema"]));
    assert!(preview.contains("postgres / schema") && preview.contains("Cargo.toml"));
    assert_eq!(fs::read(root.join("Cargo.toml")).unwrap(), manifest);
    assert_eq!(fs::read_to_string(root.join("src/main.rs")).unwrap(), MAIN);
    for path in [
        "src/config",
        "database",
        ".tenancy",
        "Cargo.lock",
        ".agents",
    ] {
        assert!(!root.join(path).exists())
    }
}
#[test]
fn rejects_integer_generation_and_non_text_keys() {
    for args in [
        &["--id", "integer"][..],
        &["--id", "string", "--length", "37"],
        &["--id", "hex", "--length", "19"],
        &["--id", "custom", "--prefix", "ORG-", "--length", "33"],
        &["--id", "assigned", "--key", "signed"],
        &["--id", "assigned", "--key", "unsigned"],
        &["--id", "assigned", "--key", "uuid"],
    ] {
        let dir = fixture();
        let mut command = vec!["--driver", "sqlite", "--yes"];
        command.extend_from_slice(args);
        assert!(!apply(dir.path(), &command).status.success());
        assert!(!dir.path().join("src/config/tenancy.rs").exists());
    }
}

#[test]
fn renders_all_generators_and_preserves_the_same_install_on_retry() {
    for id in [
        "uuid-v7", "uuid-v4", "ulid", "custom", "assigned", "string", "hex",
    ] {
        let dir = fixture();
        let root = dir.path();
        let args = [
            "--driver", "sqlite", "--yes", "--id", id, "--agents", "none",
        ];
        success(apply(root, &args));
        let config = root.join("src/config/tenancy.rs");
        let body = fs::read_to_string(&config).unwrap();
        assert!(!root.join("src/config/tenancy_setup.rs").exists());
        assert!(!body.contains("pub mod setup;"));
        assert!(body.contains("Tenant::id_generation()"));
        let tenant = fs::read_to_string(root.join("src/models/tenant.rs")).unwrap();
        assert_eq!(tenant.contains("generator::"), id == "custom");
        let expected = match id {
            "uuid-v7" => "BuiltinIdGenerator::UuidV7)",
            "uuid-v4" => "BuiltinIdGenerator::Uuid)",
            "ulid" => "BuiltinIdGenerator::Ulid)",
            "string" => "BuiltinIdGenerator::RandomString",
            "hex" => "BuiltinIdGenerator::RandomHex",
            "assigned" => "IdGeneration::ModelAssigned",
            _ => "IdGeneration::Custom",
        };
        assert!(tenant.contains(expected), "{tenant}");
        let dir = root.join("database/migrations");
        let tenants =
            fs::read_to_string(dir.join("0001_01_01_000004_create_tenants_table.rs")).unwrap();
        let domains =
            fs::read_to_string(dir.join("0001_01_01_000006_create_domains_table.rs")).unwrap();
        assert!(tenants.contains("table.string(\"id\").length(36).primary()"));
        assert!(domains.contains("table.string(\"tenant_id\").length(36)"));
        assert!(domains.contains("table.id()"));
        assert!(!body.contains("install_uids"));
        for model in ["tenant", "domain"] {
            let src = fs::read_to_string(root.join(format!("src/models/{model}.rs"))).unwrap();
            assert!(src.contains("type Key = String;"))
        }
        assert_eq!(
            fs::read_dir(root.join("database/migrations"))
                .unwrap()
                .count(),
            4
        );
        success(apply(root, &args));
        success(skills(root, &["--check"]));
        assert!(!root.join(".agents").exists());
        assert_eq!(fs::read_to_string(config).unwrap(), body);
    }
}

#[test]
fn resumes_partial_install_and_accepts_the_original_header_spelling() {
    let dir = fixture();
    let root = dir.path();
    let args = [
        "--driver",
        "sqlite",
        "--yes",
        "--identification",
        "header",
        "--central",
        "central.test",
        "--header",
        "X-School-Id",
        "--agents",
        "codex",
    ];
    success(apply(root, &args));
    let record = root.join(".tenancy/installation.json");
    let pending = root.join(".tenancy/installation.pending.json");
    let skill = root.join(".agents/skills/tenancy-feedback/SKILL.md");
    let original_record = fs::read(&record).unwrap();
    fs::rename(&record, &pending).unwrap();
    fs::remove_file(&skill).unwrap();
    fs::write(root.join("src/main.rs"), MAIN).unwrap();

    success(apply(root, &args));
    assert_eq!(fs::read(&record).unwrap(), original_record);
    assert!(skill.is_file());
    assert!(!pending.exists());
    success(skills(root, &["--check"]));
    success(apply(root, &args));
}

#[test]
fn refuses_legacy_pending_record_before_any_source_is_published() {
    let args = ["--driver", "sqlite", "--yes", "--agents", "none"];
    let installed = fixture();
    success(apply(installed.path(), &args));
    let mut record: serde_json::Value = serde_json::from_slice(
        &fs::read(installed.path().join(".tenancy/installation.json")).unwrap(),
    )
    .unwrap();
    // The old installer recorded the planned setup file before publishing it.
    record["inputs"]["src/config/tenancy_setup.rs"] =
        record["inputs"]["src/config/tenancy.rs"].clone();
    let record = serde_json::to_vec(&record).unwrap();

    let dir = fixture();
    let root = dir.path();
    let pending = root.join(".tenancy/installation.pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, &record).unwrap();

    let result = apply(root, &args);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("original installer"));
    assert_eq!(fs::read(&pending).unwrap(), record);
    assert!(!root.join(".tenancy/installation.json").exists());
    assert!(!root.join("src/config/tenancy.rs").exists());
    assert!(
        !root
            .join("src/providers/tenant_service_provider.rs")
            .exists()
    );
    assert_eq!(fs::read_to_string(root.join("src/main.rs")).unwrap(), MAIN);
}

#[test]
fn legacy_setup_with_relative_path_is_preserved_on_reinstall_and_skill_update() {
    let dir = fixture();
    let root = dir.path();
    let args = ["--driver", "sqlite", "--yes", "--agents", "codex"];
    success(apply(root, &args));
    let config = root.join("src/config/tenancy.rs");
    let provider = root.join("src/providers/tenant_service_provider.rs");
    let setup = root.join("src/config/tenancy_setup.rs");
    let legacy_config = format!(
        "{}\n#[path = \"./tenancy_setup.rs\"]\npub mod setup;\n",
        include_str!("../../../templates/tenancy.rs")
    );
    let legacy_provider = include_str!("../../../templates/tenant_service_provider.rs").replace(
        "ConfiguredTenancyProvider::default()",
        "super::tenancy_config::setup::provider(ConfiguredTenancyProvider::default())",
    );
    let legacy_setup = "pub fn provider(provider: stero_tenancy::ConfiguredTenancyProvider) -> stero_tenancy::ConfiguredTenancyProvider { provider }\n// Customized legacy bindings\n";
    fs::write(&config, &legacy_config).unwrap();
    fs::write(&provider, &legacy_provider).unwrap();
    fs::write(&setup, legacy_setup).unwrap();
    success(skills(root, &["--update"]));
    success(skills(root, &["--check"]));
    success(apply(root, &args));
    for (path, expected) in [
        (&config, legacy_config.as_str()),
        (&provider, legacy_provider.as_str()),
        (&setup, legacy_setup),
    ] {
        assert_eq!(fs::read_to_string(path).unwrap(), expected);
    }
    let reference = fs::read_to_string(root.join("docs/tenancy/application.md")).unwrap();
    assert!(reference.contains("src/config/tenancy_setup.rs"));
    let record = fs::read(root.join(".tenancy/installation.json")).unwrap();
    fs::remove_file(&setup).unwrap();
    let result = apply(root, &args);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("legacy setup file"));
    assert!(!setup.exists());
    assert_eq!(fs::read_to_string(config).unwrap(), legacy_config);
    assert_eq!(fs::read_to_string(provider).unwrap(), legacy_provider);
    assert_eq!(
        fs::read(root.join(".tenancy/installation.json")).unwrap(),
        record
    );
}

#[test]
fn abandoned_legacy_setup_is_not_overwritten_or_adopted_as_a_fresh_install() {
    let dir = fixture();
    let root = dir.path();
    let setup = root.join("src/config/tenancy_setup.rs");
    fs::create_dir_all(setup.parent().unwrap()).unwrap();
    fs::write(&setup, "// Previous application bindings\n").unwrap();
    let result = apply(root, &["--driver", "sqlite", "--yes"]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("legacy setup file preserved"));
    assert_eq!(
        fs::read_to_string(setup).unwrap(),
        "// Previous application bindings\n"
    );
    assert_eq!(fs::read_to_string(root.join("src/main.rs")).unwrap(), MAIN);
    assert!(!root.join("src/config/tenancy.rs").exists());
    assert!(!root.join("src/providers").exists());
    assert!(!root.join(".tenancy").exists());
}

#[test]
fn discovery_respects_first_dotenv_assignment() {
    let dir = fixture();
    let root = dir.path();
    fs::write(
        root.join(".env"),
        "DB_CONNECTION=sqlite\nDB_CONNECTION=postgres\n",
    )
    .unwrap();
    let output = success(apply(root, &["--dry-run"]));
    assert!(output.contains(env!("LARAVEL_RUST_VERSION")));
    assert!(output.contains("sqlite / dedicated"));
}

#[cfg(unix)]
#[test]
fn interactive_postgres_schema_compiles_without_sqlite() {
    let dir = feature_fixture("\"postgres\"");
    let root = dir.path();
    success(apply(
        root,
        &[
            "--driver",
            "postgres",
            "--yes",
            "--isolation",
            "schema",
            "--services",
            "cache",
            "--agents",
            "none",
        ],
    ));
    cargo(root, &["check", "--offline", "--all-targets"]);
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(manifest.contains("features = [\"postgres\"]"));
    assert!(!manifest.contains("\"sqlite\""));
}

#[cfg(unix)]
#[test]
fn guided_mysql_and_mariadb_provider_compile_without_sqlite() {
    for driver in ["mysql", "mariadb"] {
        let dir = feature_fixture("\"mysql\"");
        let root = dir.path();
        success(apply(
            root,
            &[
                "--driver",
                driver,
                "--yes",
                "--services",
                "cache",
                "--agents",
                "none",
            ],
        ));
        assert!(!root.join("src/config/tenancy_setup.rs").exists());
        let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(manifest.contains("features = [\"mysql\"]"));
        assert!(!manifest.contains("\"sqlite\""));
        cargo(root, &["check", "--offline", "--all-targets"]);
    }
}

#[test]
fn detects_services_and_generates_consent_gated_feedback_without_secrets() {
    let dir = fixture();
    let root = dir.path();
    fs::write(root.join("AGENTS.md"), "keep").unwrap();
    fs::write(root.join(".env"),"DB_CONNECTION=sqlite\nAPP_URL=https://central.test\nMAIL_PASSWORD=never-print-this\nCACHE_STORE=file\nFILESYSTEM_DISK=local\nSESSION_DRIVER=database\nQUEUE_CONNECTION=database\n").unwrap();
    fs::write(
        root.join("src/payments.rs"),
        "pub struct Payments;const SECRET:&str=\"never-print-this\";",
    )
    .unwrap();
    success(apply(
        root,
        &[
            "--quick",
            "--yes",
            "--agents",
            "codex,claude",
            "--id",
            "custom",
            "--prefix",
            "EDU-",
            "--deletion",
            "retention",
            "--retention-days",
            "90",
            "--extension",
            "payments=src/payments.rs",
        ],
    ));
    let settings = fs::read_to_string(root.join("src/config/tenancy.rs")).unwrap();
    let provider =
        fs::read_to_string(root.join("src/providers/tenant_service_provider.rs")).unwrap();
    assert!(!root.join("src/config/tenancy_setup.rs").exists());
    assert!(
        settings.contains("Provisioning::Background;")
            && settings.contains("RetainDays(90)")
            && settings.contains("central.test")
    );
    assert!(!settings.contains("pub fn service_inputs"));
    assert!(provider.contains("pub fn service_inputs") && provider.contains("pub mod setup {"));
    let reference = fs::read_to_string(root.join("docs/tenancy/application.md")).unwrap();
    assert!(!reference.contains("tenancy_setup.rs"));
    assert_eq!(fs::read_to_string(root.join("AGENTS.md")).unwrap(), "keep");
    for dir in [".agents", ".claude"] {
        for name in [
            "resources",
            "queues",
            "feedback",
            "custom-id-generator",
            "custom-payments",
        ] {
            let skill =
                fs::read_to_string(root.join(format!("{dir}/skills/tenancy-{name}/SKILL.md")))
                    .unwrap();
            assert!(!skill.contains("never-print-this"));
            if name == "feedback" {
                assert!(
                    skill.contains("explicit developer confirmation")
                        && skill.contains("open and closed")
                        && skill.contains("copyable draft")
                        && skill.contains("provide the upstream issue tracker")
                )
            } else {
                assert!(skill.contains("tenancy-feedback"))
            }
        }
    }
    assert!(
        !fs::read_to_string(root.join(".tenancy/installation.json"))
            .unwrap()
            .contains("never-print-this")
    );
    success(skills(root, &["--check"]));
    let path = root.join(".agents/skills/tenancy-feedback/SKILL.md");
    fs::remove_file(&path).unwrap();
    assert!(!skills(root, &["--check"]).status.success());
    success(skills(root, &["--update", "--dry-run"]));
    assert!(!path.exists());
    success(skills(root, &["--update"]));
    fs::write(&path, "my edited guidance").unwrap();
    assert!(!skills(root, &["--update"]).status.success());
    assert_eq!(fs::read_to_string(path).unwrap(), "my edited guidance");
}
#[test]
fn reuses_factories_and_allows_service_opt_out() {
    let dir = fixture();
    let root = dir.path();
    fs::write(
        root.join(".env"),
        "DB_CONNECTION=sqlite\nQUEUE_CONNECTION=database\n",
    )
    .unwrap();
    success(apply(
        root,
        &[
            "--yes",
            "--id",
            "custom",
            "--factory",
            "crate::school::generator",
            "--key",
            "text",
            "--services",
            "none",
            "--agents",
            "none",
        ],
    ));
    assert!(!root.join("src/generators").exists());
    assert!(
        fs::read_to_string(root.join("src/models/tenant.rs"))
            .unwrap()
            .contains("IdGeneration::Custom(crate::school::generator())")
    );
    let missing = skills(root, &["--agents", "claude"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("--extension id-factory="));
    fs::write(root.join("src/ids.rs"), "pub fn generator() {}").unwrap();
    success(skills(
        root,
        &["--agents", "claude", "--extension", "id-factory=src/ids.rs"],
    ));
    assert!(!root.join(".agents").exists());
    assert!(!root.join(".claude/skills/tenancy-queues").exists());
    assert!(
        root.join(".claude/skills/tenancy-custom-id-factory/SKILL.md")
            .is_file()
    );
    success(skills(root, &["--check"]));
    fs::write(root.join("src/ids.rs"), "pub fn generator() { todo!() }").unwrap();
    assert!(!skills(root, &["--check"]).status.success());
}

#[test]
fn tracks_custom_factory_implementation_and_preserves_edited_guidance() {
    let dir = fixture();
    let root = dir.path();
    let implementation = root.join("src/ids/mod.rs");
    fs::create_dir(root.join("src/ids")).unwrap();
    fs::write(&implementation, "pub fn generator() {}").unwrap();
    success(apply(
        root,
        &[
            "--yes",
            "--driver",
            "sqlite",
            "--agents",
            "codex",
            "--id",
            "custom",
            "--factory",
            "crate::ids::generator",
        ],
    ));
    let skill = root.join(".agents/skills/tenancy-custom-id-factory/SKILL.md");
    let body = fs::read_to_string(&skill).unwrap();
    assert!(body.contains("src/ids/mod.rs") && body.contains("tenancy-feedback"));
    success(skills(root, &["--check"]));
    fs::write(
        &implementation,
        "pub fn generator() { let _ = \"private-value\"; }",
    )
    .unwrap();
    assert!(!skills(root, &["--check"]).status.success());
    success(skills(root, &["--update"]));
    assert!(
        !fs::read_to_string(&skill)
            .unwrap()
            .contains("private-value")
    );
    success(skills(root, &["--check"]));
    fs::write(&skill, "local annotations").unwrap();
    assert!(!skills(root, &["--update"]).status.success());
    assert_eq!(fs::read_to_string(&skill).unwrap(), "local annotations");
}
#[test]
fn binds_existing_model_types_and_refuses_conflicting_choices() {
    let dir = fixture();
    let root = dir.path();
    success(apply(
        root,
        &[
            "--yes",
            "--driver",
            "sqlite",
            "--tenant-model",
            "crate::models::School",
            "--domain-model",
            "crate::models::Host",
        ],
    ));
    assert!(!root.join("src/models").exists());
    assert!(
        fs::read_to_string(root.join("src/config/tenancy.rs"))
            .unwrap()
            .contains("use crate::models::School as Tenant")
    );
    assert!(!apply(root, &["--yes", "--id", "integer"]).status.success());
}
#[test]
fn recognizes_application_extensions_and_source_drift() {
    let dir = fixture();
    let root = dir.path();
    success(apply(
        root,
        &["--driver", "sqlite", "--agents", "codex", "--yes"],
    ));
    let path = root.join("src/providers/tenant_service_provider.rs");
    let source=fs::read_to_string(&path).unwrap().replace("ConfiguredTenancyProvider::default()",r#"ConfiguredTenancyProvider::default().extension(stero_tenancy::provider::Facility::Feature,"admissions",|_,_|Ok(()))"#);
    fs::write(&path, &source).unwrap();
    assert!(!skills(root, &["--check"]).status.success());
    success(skills(root, &["--update"]));
    success(skills(root, &["--check"]));
    assert!(
        root.join(".agents/skills/tenancy-custom-feature-admissions/SKILL.md")
            .is_file()
    );
    assert_eq!(fs::read_to_string(path).unwrap(), source);
}
#[cfg(unix)]
#[test]
fn refuses_symlinked_skills_before_any_publication() {
    let dir = fixture();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::os::unix::fs::symlink(outside.path(), root.join(".agents")).unwrap();
    assert!(
        !apply(root, &["--driver", "sqlite", "--yes"])
            .status
            .success()
    );
    assert!(!root.join("database").exists());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[test]
fn optional_migrations_follow_services_and_can_be_added_later() {
    for services in ["none", "queue", "sync", "queue,sync"] {
        let dir = fixture();
        let root = dir.path();
        success(apply(
            root,
            &[
                "--driver",
                "sqlite",
                "--yes",
                "--agents",
                "none",
                "--services",
                services,
            ],
        ));
        let migrations = root.join("database/migrations");
        let queue = migrations.join("0001_01_01_000008_create_tenancy_queue_tables.rs");
        let sync = migrations.join("0001_01_01_000009_create_tenancy_sync_tables.rs");
        assert_eq!(queue.exists(), services.contains("queue"));
        assert_eq!(sync.exists(), services.contains("sync"));
        let config = root.join("src/config/tenancy.rs");
        let original = fs::read(&config).unwrap();
        let core =
            fs::read_to_string(migrations.join("0001_01_01_000007_create_tenancy_tables.rs"))
                .unwrap();
        assert!(!core.contains("tenancy_queue_") && !core.contains("tenancy_sync_"));
        if services == "none" {
            success(apply(root, &["--dry-run", "--publish-migrations", "queue"]));
            assert!(!queue.exists());
            success(apply(root, &["--yes", "--publish-migrations", "queue"]));
            assert!(queue.exists() && !sync.exists());
            success(apply(root, &["--yes", "--publish-migrations", "sync"]));
            success(apply(
                root,
                &["--yes", "--publish-migrations", "queue,sync"],
            ));
            success(apply(root, &["--yes"]));
            assert_eq!(fs::read(&config).unwrap(), original);
            assert!(
                !fs::read_to_string(&queue)
                    .unwrap()
                    .contains("tenancy_sync_")
            );
            assert!(
                !fs::read_to_string(&sync)
                    .unwrap()
                    .contains("tenancy_queue_")
            );
        }
    }
}
