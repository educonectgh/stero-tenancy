//! Run independently of the host, including before its first provider boot.
mod source;

use serde_json::Value;
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};
use tempfile::NamedTempFile;

const CONFIG: &str = include_str!("../../templates/tenancy.rs");
const PROVIDER: &str = include_str!("../../templates/tenant_service_provider.rs");
const PUBLISH: &[(&str, &str, &str, bool)] = &[
    (
        "src/models/tenant.rs",
        include_str!("../../templates/tenant.rs"),
        "Tenant",
        true,
    ),
    (
        "src/models/domain.rs",
        include_str!("../../templates/domain.rs"),
        "Domain",
        true,
    ),
    (
        "src/routes/tenant.rs",
        include_str!("../../templates/tenant_routes.rs"),
        "routes",
        false,
    ),
    (
        "database/migrations/0001_create_tenants.rs",
        include_str!("../../templates/create_tenants.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0002_create_domains.rs",
        include_str!("../../templates/create_domains.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0003_create_native_leases.rs",
        include_str!("../../templates/create_native_leases.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0004_create_native_fleet.rs",
        include_str!("../../templates/create_native_fleet.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0005_create_native_receipts.rs",
        include_str!("../../templates/create_native_receipts.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0006_create_native_runtime.rs",
        include_str!("../../templates/create_native_runtime.rs"),
        "migrate",
        false,
    ),
];

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let command = args.next();
    let root = PathBuf::from(args.next().unwrap_or_else(|| ".".into()));
    if command.as_deref() != Some("tenancy:install".as_ref()) || args.next().is_some() {
        eprintln!("usage: stero-tenancy tenancy:install [HOST_DIRECTORY]");
        return ExitCode::from(2);
    }
    match install(&root) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tenancy:install failed in {}: {error}", root.display());
            ExitCode::FAILURE
        }
    }
}

fn check_manifest(root: &Path) -> io::Result<&'static str> {
    let manifest = root.join("Cargo.toml");
    let result = Command::new("cargo")
        .current_dir(root)
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
            "Cargo.toml",
        ])
        .output()?;
    if !result.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&result.stderr).into_owned(),
        ));
    }
    let metadata: Value = serde_json::from_slice(&result.stdout)?;
    let package = metadata["packages"]
        .as_array()
        .and_then(|packages| {
            packages
                .iter()
                .find(|p| p["manifest_path"] == manifest.to_string_lossy().as_ref())
        })
        .ok_or_else(|| {
            io::Error::other("unsupported layout: select the application package directory")
        })?;
    let dependency = |name: &str| {
        package["dependencies"]
            .as_array()
            .and_then(|deps| {
                deps.iter().find(|d| {
                    d["name"] == name
                        && d["kind"].is_null()
                        && d["optional"] == false
                        && d["target"].is_null()
                        && (d["rename"].is_null()
                            || (name == "laravel-rust" && d["rename"] == "laravel"))
                })
            })
            .ok_or_else(|| {
                io::Error::other(format!("Cargo.toml needs a direct dependency on {name}"))
            })
    };
    dependency("laravel-rust")?;
    let tenancy = dependency("stero-tenancy")?;
    let has = |feature: &str| {
        tenancy["features"]
            .as_array()
            .is_some_and(|features| features.iter().any(|value| value.as_str() == Some(feature)))
    };
    if tenancy["uses_default_features"] == true || has("default") || has("sqlite") {
        Ok("Sqlite")
    } else if has("postgres") {
        Ok("Postgres")
    } else if has("mysql") {
        Ok("MySql")
    } else {
        Err(io::Error::other(
            "enable a stero-tenancy database feature (sqlite, postgres or mysql) for the Tenancy config section",
        ))
    }
}

// Reject existing symlinks in the managed source paths.
fn exists(path: &Path, directory: bool) -> io::Result<bool> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Ok(m) if (directory && m.is_dir()) || (!directory && m.is_file()) => Ok(true),
        Ok(_) => Err(io::Error::other(format!(
            "unsupported layout at {} (wrong type or symlink)",
            path.display()
        ))),
        Err(e) => Err(e),
    }
}

fn stage(path: &Path, contents: &str) -> io::Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
    temp.write_all(contents.as_bytes())?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn at(path: &Path, error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{}: {error}", path.display()))
}

fn checked_path(root: &Path, relative: &str, directory: bool) -> io::Result<(PathBuf, bool)> {
    let path = root.join(relative);
    // Examine every parent to reject symlink traversal before publishing.
    let mut parent = root.to_owned();
    let mut segments = Path::new(relative).components().peekable();
    while let Some(segment) = segments.next() {
        parent.push(segment.as_os_str());
        if segments.peek().is_some() {
            exists(&parent, true)?;
        }
    }
    let present = exists(&path, directory)?;
    Ok((path, present))
}

fn publish(path: &Path, contents: &str, present: bool) -> io::Result<()> {
    if present {
        println!("Preserved {}", path.display());
    } else {
        let parent = path.parent().ok_or_else(|| at(path, "missing parent"))?;
        fs::create_dir_all(parent).map_err(|e| at(parent, e))?;
        stage(path, contents)
            .map_err(|e| at(path, e))?
            .persist_noclobber(path)
            .map_err(|e| at(path, e))?;
        println!("Created {}", path.display());
    }
    Ok(())
}

// The installer has no database connection or migration-history authority.
// Refuse old locations rather than move files or create parallel migrations.
fn check_migration_layout(root: &Path) -> io::Result<()> {
    for relative in ["database/tenancy_migrations", "database/tenant_migrations"] {
        let (path, present) = checked_path(root, relative, true)?;
        if present {
            return Err(at(
                &path,
                "legacy tenancy migration layout; preserve files and review migration history and schema before moving them (see installer README)",
            ));
        }
    }
    Ok(())
}

fn install(root: &Path) -> io::Result<()> {
    let root = root.canonicalize()?;
    let adapter = check_manifest(&root)?;
    let src = root.join("src");
    if !exists(&src, true)? {
        return Err(io::Error::other(
            "unsupported layout: missing src directory",
        ));
    }
    let app = src.join("app.rs");
    let (entry, function) = if exists(&app, false)? {
        (app, "configure")
    } else {
        (src.join("main.rs"), "main")
    };
    if !exists(&entry, false)? {
        return Err(io::Error::other(
            "unsupported layout: expected src/app.rs or src/main.rs",
        ));
    }
    let original = fs::read_to_string(&entry).map_err(|e| at(&entry, e))?;
    let updated = source::register(&original, function)
        .map_err(|e| io::Error::other(format!("unsupported layout in {}: {e}", entry.display())))?;
    let updated = source::register_published_modules(&updated).map_err(|e| at(&entry, e))?;
    let dir = src.join("config");
    let config = dir.join("tenancy.rs");
    let present = exists(&dir, true)? && exists(&config, false)?;
    if present {
        let existing = fs::read_to_string(&config).map_err(|e| at(&config, e))?;
        source::check_config(&existing).map_err(|e| at(&config, e))?;
    }

    let providers = src.join("providers");
    let provider = providers.join("tenant_service_provider.rs");
    let provider_present = exists(&providers, true)? && exists(&provider, false)?;
    if provider_present {
        let existing = fs::read_to_string(&provider).map_err(|e| at(&provider, e))?;
        source::check_provider(&existing).map_err(|e| at(&provider, e))?;
    }

    // Preflight every generated artifact before the first filesystem write.
    check_migration_layout(&root)?;
    let mut plan = Vec::new();
    for (relative, contents, symbol, model) in PUBLISH {
        let (path, present) = checked_path(&root, relative, false)?;
        if present {
            let existing = fs::read_to_string(&path).map_err(|e| at(&path, e))?;
            if *symbol == "migrate" {
                // A relocated old file can have the very same function and
                // migration name. Preserve formatting/comments, but never
                // accept altered executable migration content as a new schema.
                let existing_tokens = existing.parse::<proc_macro2::TokenStream>();
                let template_tokens = contents.parse::<proc_macro2::TokenStream>();
                if !matches!((existing_tokens, template_tokens), (Ok(a), Ok(b)) if a.to_string() == b.to_string())
                {
                    return Err(at(
                        &path,
                        "existing migration differs from the current template; preserve it and review migration history and schema (see installer README)",
                    ));
                }
            } else {
                source::check_published(&existing, symbol, *model).map_err(|e| at(&path, e))?;
            }
        }
        plan.push((path, *contents, present));
    }
    let (tenant_migrations, _) = checked_path(&root, "database/migrations/tenant", true)?;

    for (path, contents, present) in plan {
        publish(&path, contents, present)?;
    }
    fs::create_dir_all(&tenant_migrations).map_err(|e| at(&tenant_migrations, e))?;

    // Publish application-owned files before the entry-point change. A retry
    // preserves either file if the later source replacement fails.
    if !provider_present {
        fs::create_dir_all(&providers).map_err(|e| at(&providers, e))?;
        stage(&provider, PROVIDER)
            .map_err(|e| at(&provider, e))?
            .persist_noclobber(&provider)
            .map_err(|e| at(&provider, e))?;
        println!("Created {}", provider.display());
    } else {
        println!("Preserved {}", provider.display());
    }

    // Publish the config first. If updating the builder fails, it is safe to
    // retry with that config present. Never overwrite an existing config.
    if !present {
        fs::create_dir_all(&dir).map_err(|e| at(&dir, e))?;
        let contents = CONFIG.replace(
            "DatabaseAdapter::Sqlite",
            &format!("DatabaseAdapter::{adapter}"),
        );
        stage(&config, &contents)
            .map_err(|e| at(&config, e))?
            .persist_noclobber(&config)
            .map_err(|e| at(&config, e))?;
        println!("Created {}", config.display());
    } else {
        println!("Preserved {}", config.display());
    }
    if updated != original {
        let temp = stage(&entry, &updated).map_err(|e| at(&entry, e))?;
        temp.as_file()
            .set_permissions(entry.metadata()?.permissions())
            .map_err(|e| at(&entry, e))?;
        if fs::read_to_string(&entry).map_err(|e| at(&entry, e))? != original {
            return Err(io::Error::other(format!(
                "{} changed during installation, retry",
                entry.display()
            )));
        }
        temp.persist(&entry).map_err(|e| at(&entry, e))?;
        println!("Updated {}", entry.display());
    } else {
        println!("Tenancy already registered in {}", entry.display());
    }
    println!(
        "Review src/config/tenancy.rs and Laravel's central connection, then run migrate --database <central-name>. Publishing grants no access and does not initialize tenants."
    );
    Ok(())
}
