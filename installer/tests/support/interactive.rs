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
            "--driver", "sqlite", "--id", "hex", "--length", "129", "--yes",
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
fn renders_all_generators_and_preserves_the_same_install_on_retry() {
    for (id, ty) in [
        ("uuid-v7", "Uuid"),
        ("uuid-v4", "Uuid"),
        ("ulid", "Ulid"),
        ("integer", "i64"),
        ("custom", "String"),
        ("assigned", "String"),
        ("string", "String"),
        ("hex", "String"),
    ] {
        let dir = fixture();
        let root = dir.path();
        let args = [
            "--driver", "sqlite", "--yes", "--id", id, "--agents", "none",
        ];
        success(apply(root, &args));
        let config = root.join("src/config/tenancy.rs");
        let body = fs::read_to_string(&config).unwrap();
        assert_eq!(body.contains("generator::"), id == "custom");
        assert!(!body.contains("install_uids"));
        for model in ["tenant", "domain"] {
            let src = fs::read_to_string(root.join(format!("src/models/{model}.rs"))).unwrap();
            assert!(src.contains(&format!("type Key = {ty};")))
        }
        assert_eq!(
            fs::read_dir(root.join("database/migrations"))
                .unwrap()
                .count(),
            7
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
    let setup = fs::read_to_string(root.join("src/config/tenancy_setup.rs")).unwrap();
    assert!(
        setup.contains("Provisioning::Background;")
            && setup.contains("RetainDays(90)")
            && setup.contains("central.test")
    );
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
                        && skill.contains(&format!("{}/issues", env!("CARGO_PKG_REPOSITORY")))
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
            "unsigned",
            "--services",
            "none",
            "--agents",
            "none",
        ],
    ));
    assert!(!root.join("src/generators").exists());
    assert!(
        fs::read_to_string(root.join("src/config/tenancy.rs"))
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
