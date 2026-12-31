//! Run independently of the host, including before its first provider boot.
mod options;
mod render;
mod skills;
mod source;
use clap::Parser;
use options::{Action, Cli, Discovery, Install, Plan, choose, fail, terminal};
use skills::{CONFIG_PATH, GEN_PATH, PROVIDER_PATH, Record, SETUP_PATH};

use serde_json::Value;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};
use tempfile::NamedTempFile;

const CONFIG: &str = include_str!("../templates/tenancy.rs");
const PROVIDER: &str = include_str!("../templates/tenant_service_provider.rs");
const PUBLISH: &[(&str, &str, &str, bool)] = &[
    (
        "src/models/tenant.rs",
        include_str!("../templates/tenant.rs"),
        "Tenant",
        true,
    ),
    (
        "src/models/domain.rs",
        include_str!("../templates/domain.rs"),
        "Domain",
        true,
    ),
    (
        "src/routes/tenant.rs",
        include_str!("../templates/tenant_routes.rs"),
        "routes",
        false,
    ),
    (
        "database/migrations/0001_create_tenants.rs",
        include_str!("../templates/create_tenants.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0002_create_domains.rs",
        include_str!("../templates/create_domains.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0003_create_native_leases.rs",
        include_str!("../templates/create_native_leases.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0004_create_native_fleet.rs",
        include_str!("../templates/create_native_fleet.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0005_create_native_receipts.rs",
        include_str!("../templates/create_native_receipts.rs"),
        "migrate",
        false,
    ),
    (
        "database/migrations/0006_create_native_runtime.rs",
        include_str!("../templates/create_native_runtime.rs"),
        "migrate",
        false,
    ),
];

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Action::Install(a) => install(*a),
        Action::Skills(a) => skills::command(a),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rust-tenancy: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check_manifest(root: &Path, ensure_features: bool) -> io::Result<()> {
    let manifest = root.join("Cargo.toml");
    let result = Command::new("cargo")
        .current_dir(root)
        .args([
            "metadata",
            "--offline",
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
    for name in ["laravel-rust", "rust-tenancy-lab"] {
        let declared = package["dependencies"].as_array().and_then(|deps| {
            deps.iter().find(|d| {
                d["name"] == name
                    && d["kind"].is_null()
                    && d["optional"] == false
                    && d["target"].is_null()
                    && (d["rename"].is_null()
                        || (name == "laravel-rust" && d["rename"] == "laravel"))
            })
        });
        let Some(dep) = declared else {
            return Err(io::Error::other(format!(
                "Cargo.toml needs a direct dependency on {name}"
            )));
        };
        if name == "laravel-rust"
            && !matches!(
                dep["req"]
                    .as_str()
                    .unwrap_or("")
                    .trim_start_matches(['^', '=', '~']),
                "0.7" | "0.7.0" | "0.7.*"
            )
        {
            return Err(fail("Expected a Laravel Rust 0.7 application"));
        }
        if ensure_features
            && name == "rust-tenancy-lab"
            && dep["uses_default_features"] == false
            && !dep["features"].as_array().is_some_and(|features| {
                features.iter().any(|feature| {
                    matches!(
                        feature.as_str(),
                        Some("default" | "sqlite" | "postgres" | "mysql" | "inertia" | "redis")
                    )
                })
            })
        {
            return Err(io::Error::other(
                "enable the rust-tenancy-lab sqlite feature for the Tenancy config section",
            ));
        }
    }
    Ok(())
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

fn read(root: &Path, name: &str) -> io::Result<Option<String>> {
    if Path::new(name)
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(fail("Unsafe relative path"));
    }
    let (path, present) = checked_path(root, name, false)?;
    if present {
        fs::read_to_string(&path)
            .map(Some)
            .map_err(|e| at(&path, e))
    } else {
        Ok(None)
    }
}
#[derive(Default)]
struct Changes(Vec<(String, Option<String>, String)>);
impl Changes {
    fn put(&mut self, path: &str, old: Option<String>, new: String) {
        if old.as_ref() != Some(&new) {
            self.0.push((path.into(), old, new))
        }
    }
    fn show(&self) {
        for (name, old, _) in &self.0 {
            println!(
                "  {:<10} {name}",
                if old.is_none() { "Create" } else { "Update" }
            )
        }
    }
    fn apply(self, root: &Path) -> io::Result<()> {
        let mut files = vec![];
        for (name, old, new) in self.0 {
            let (path, _) = checked_path(root, &name, false)?;
            fs::create_dir_all(path.parent().unwrap())?;
            let temp = stage(&path, &new)?;
            if old.is_some() {
                temp.as_file()
                    .set_permissions(path.metadata()?.permissions())?;
            }
            files.push((name, old, temp));
        }
        for (name, old, temp) in files {
            if read(root, &name)? != old {
                return Err(fail(&format!(
                    "{name} changed during installation. Review and retry."
                )));
            }
            if old.is_some() {
                temp.persist(root.join(name)).map_err(|e| e.error)?;
            } else {
                temp.persist_noclobber(root.join(name))
                    .map_err(|e| e.error)?;
            }
        }
        Ok(())
    }
}

fn install(args: Install) -> io::Result<()> {
    let root = args.root.canonicalize()?;
    checked_path(&root, "Cargo.toml", false)?;
    checked_path(&root, "Cargo.lock", false)?;
    let saved = Record::load(&root)?;
    let config = read(&root, CONFIG_PATH)?;
    let provider = read(&root, PROVIDER_PATH)?;
    let existing = config.is_some() || saved.is_some();
    let interactive = terminal() && !args.non_interactive && !args.yes;
    let plain = !interactive
        && !args.non_interactive
        && !args.yes
        && !args.guided
        && !args.quick
        && !args.dry_run
        && args.choices == Default::default()
        && args.extension.is_empty();
    check_manifest(&root, plain || existing)?;
    check_migration_layout(&root)?;
    let tenant_dir = checked_path(&root, "database/migrations/tenant", true)?;
    let (entry, function) = if read(&root, "src/app.rs")?.is_some() {
        ("src/app.rs", "configure")
    } else {
        ("src/main.rs", "main")
    };
    let original = read(&root, entry)?
        .ok_or_else(|| fail("unsupported layout: expected src/app.rs or src/main.rs"))?;
    let registered = source::register(&original, function)
        .map_err(|e| fail(&format!("unsupported layout in {entry}: {e}")))?;
    if let Some(s) = &config {
        source::check_config(s).map_err(|e| at(Path::new(CONFIG_PATH), e))?;
    }
    if let Some(s) = &provider {
        source::check_provider(s).map_err(|e| at(Path::new(PROVIDER_PATH), e))?;
    }
    let discovery = Discovery::inspect(&root)?;
    if args.guided && !interactive {
        return Err(fail("Guided mode needs a terminal"));
    }
    if !interactive
        && !args.yes
        && !args.dry_run
        && (!plain || !existing && discovery.driver.is_some())
    {
        return Err(fail("Use --yes to apply or --dry-run to preview"));
    }
    if let Some(r) = &saved {
        if config.is_none() || read(&root, SETUP_PATH)?.is_none() {
            return Err(fail(
                "Restore the existing tenancy configuration before reinstalling",
            ));
        }
        r.check_retry(&args.choices, &args.extension)?;
        if discovery.driver.is_some_and(|d| d != r.plan.driver) {
            return Err(fail(
                "Central driver changed since installation. Review existing configuration.",
            ));
        }
    } else if existing && (args.choices != Default::default() || !args.extension.is_empty()) {
        return Err(fail(
            "Existing configuration preserved. Review application settings manually.",
        ));
    }
    println!(
        "Laravel Rust 0.7 • {entry} • central engine {} • services {}",
        discovery.driver.unwrap_or("undetermined"),
        discovery.services
    );
    if !original.contains(".with_migrations(") {
        println!("Check central migration registration and build.rs before migrating.")
    }
    let mut guided = if interactive && !existing && !args.quick && !args.guided {
        match choose(
            "Rust Tenancy",
            &["Guided installation", "Quick installation", "Cancel"],
            0,
        )? {
            0 => true,
            1 => false,
            _ => return Ok(()),
        }
    } else {
        args.guided && !existing
    };
    loop {
        let choice = if let Some(r) = &saved {
            Some(r.plan.clone())
        } else if plain || existing {
            None
        } else {
            match args.choices.resolve(&discovery, guided, interactive) {
                Ok(p) => Some(p),
                Err(e)
                    if guided
                        && choose(&e.to_string(), &["Review configuration", "Cancel"], 0)? == 0 =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            }
        };
        let mut files = Changes::default();
        let manifest = read(&root, "Cargo.toml")?.ok_or_else(|| fail("Missing Cargo.toml"))?;
        if let Some(p) = &choice {
            println!(
                "{} / {} • {} ({}) • {} • services {}\nProvision {} • delete {} • skills {}",
                p.driver,
                p.isolation,
                p.id,
                p.key,
                p.identification,
                p.services,
                p.provisioning,
                p.deletion,
                p.agents
            );
            if p.example() {
                println!(
                    "Generator {} • prefix {} • {} random characters",
                    p.generator_name, p.prefix, p.length
                )
            }
            if !p.factory.is_empty() {
                println!("Generator factory {}", p.factory)
            }
            if p.retention_days > 0 {
                println!("Retention {} days", p.retention_days)
            }
            if !p.central.is_empty() {
                println!(
                    "Central {} • base {} • reserved {}",
                    p.central, p.base_domain, p.reserved
                )
            }
            if !p.tenant_model.is_empty() {
                println!("Models {} and {}", p.tenant_model, p.domain_model)
            }
            if !existing {
                let updated = p.manifest(&manifest)?;
                if updated != manifest {
                    println!(
                        "Cargo will resolve features and update the lockfile after confirmation."
                    )
                }
                files.put("Cargo.toml", Some(manifest.clone()), updated);
            }
        }
        let models = choice.as_ref().is_none_or(|p| p.tenant_model.is_empty());
        let updated = source::register_published_modules(&registered, models).map_err(fail)?;
        for &(path, template, symbol, model) in PUBLISH {
            if model && !models {
                continue;
            }
            if let Some(s) = read(&root, path)? {
                if symbol == "migrate" {
                    let a = s.parse::<proc_macro2::TokenStream>();
                    let b = template.parse::<proc_macro2::TokenStream>();
                    if !matches!((a,b),(Ok(x),Ok(y)) if x.to_string()==y.to_string()) {
                        return Err(fail(&format!(
                            "{path}: existing migration differs from the current template. Review migration history and schema before continuing."
                        )));
                    }
                } else {
                    source::check_published(&s, symbol, model)
                        .map_err(|e| at(Path::new(path), e))?;
                    if model
                        && !existing
                        && choice
                            .as_ref()
                            .is_some_and(|p| !source::matches_key(&s, symbol, p.types().0))
                    {
                        return Err(fail(
                            "Existing model key needs review. Use --tenant-model and --domain-model for explicit bindings.",
                        ));
                    }
                }
                println!("  Preserve   {path}");
            } else {
                let body = choice
                    .as_ref()
                    .filter(|_| model)
                    .map(|p| p.model(template))
                    .unwrap_or_else(|| template.into());
                files.put(path, None, body);
            }
        }
        if provider.is_none() {
            files.put(
                PROVIDER_PATH,
                None,
                choice
                    .as_ref()
                    .map_or_else(|| PROVIDER.into(), Plan::provider),
            )
        }
        // Digest the final entry point if the host defines a custom factory there.
        files.put(entry, Some(original.clone()), updated);
        if config.is_none() {
            if let Some(p) = &choice {
                if provider.as_ref().is_some_and(|body| body != &p.provider())
                    && (p.services != "none" || p.isolation == "schema")
                {
                    return Err(fail(
                        "Existing provider preserved. Review the selected service and schema bindings before installing.",
                    ));
                }
                for (path, body) in [
                    (SETUP_PATH, Some(p.setup())),
                    (GEN_PATH, p.example().then(|| p.generator())),
                ] {
                    if let Some(body) = body {
                        match read(&root, path)? {
                            Some(old) if old != body => {
                                return Err(fail(&format!(
                                    "Preserve existing {path} and resolve conflict"
                                )));
                            }
                            None => files.put(path, None, body),
                            _ => {}
                        }
                    }
                }
                files.put(CONFIG_PATH, None, p.config());
                let mut r = Record::new(p.clone());
                r.generate(&root, &mut files, &args.extension, false)?;
                r.save(&root, &mut files)?;
            } else {
                files.put(CONFIG_PATH, None, CONFIG.into())
            }
        } else {
            println!("  Preserve   {CONFIG_PATH} and application policy")
        }
        for (name, _, s) in &files.0 {
            if name.ends_with(".rs") {
                syn::parse_file(s).map_err(|e| at(Path::new(name), e))?;
            }
        }
        // Keep source registration last so an interrupted publication cannot
        // register a provider without its generated config and support files.
        files.0.sort_by_key(|(path, _, _)| path == entry);
        files.show();
        if !tenant_dir.1 {
            println!("  Create     database/migrations/tenant/")
        }
        if args.dry_run {
            return Ok(());
        }
        if interactive {
            match choose(
                "Review plan",
                &["Install tenancy", "Review configuration", "Cancel"],
                0,
            )? {
                0 => {}
                1 if !existing => {
                    guided = true;
                    continue;
                }
                _ => return Ok(()),
            }
        }
        if files.0.first().is_some_and(|f| f.0 == "Cargo.toml") {
            let change = files.0.remove(0);
            let updated = change.2.clone();
            Changes(vec![change]).apply(&root)?;
            let result = Command::new("cargo")
                .current_dir(&root)
                .args(["metadata", "--format-version", "1"])
                .output();
            if !result.is_ok_and(|r| r.status.success()) {
                Changes(vec![("Cargo.toml".into(), Some(updated), manifest)]).apply(&root)?;
                return Err(fail(
                    "Cargo feature resolution failed. Manifest restored. Check lockfile and dependencies.",
                ));
            }
        }
        fs::create_dir_all(&tenant_dir.0)?;
        files.apply(&root)?;
        if let Some(p) = choice {
            if p.driver != "sqlite" {
                println!("Set a separate restricted writer_connection.")
            }
            if p.isolation == "schema" {
                println!("Verify dedicated roles and schemas before opening setup::TenantSchemas.")
            }
            if p.services != "none" {
                println!(
                    "Review setup::service_inputs before serving tenants. Raw Laravel helpers stay central."
                );
                for selected in p.services.split(',') {
                    println!(
                        "  {selected} — {}",
                        match selected {
                            "cache" => "process-local tenant cache",
                            "filesystem" => "requires a private disk root",
                            "sessions" =>
                                "requires encryption key, lifetime and membership middleware",
                            "queue" => "requires protected transport, keys and approved handlers",
                            _ => "requires an application extension",
                        }
                    );
                }
            }
            if p.column != "id" || p.identification == "advanced" {
                println!(
                    "Custom lookups need an application resolver. Native lookup uses registered hosts or IDs."
                )
            }
            println!(
                "Set private protection_directory and authorized install_uids. Bind setup::http with verified domains, membership and strict routing. Connect setup::provision and setup::retire to authorized handlers."
            );
        }
        println!(
            "Review six central migrations. Run migrate --database <central-name>, then authorized host tenancy:install. No database changed or access granted."
        );
        return Ok(());
    }
}
