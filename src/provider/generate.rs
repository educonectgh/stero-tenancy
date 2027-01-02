//! Laravel 0.7's make:migration has a private stub and a fixed central directory.
//! Use its naming conventions and public string helpers without staging central files.
use laravel::{
    console::{Console, clap},
    str::Str,
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Create a tenant migration and optionally scaffold its model.
#[derive(clap::Parser)]
#[command(name = "tenancy:make-migration")]
pub(super) struct MakeMigration {
    name: String,
    #[arg(long)]
    model: bool,
    #[arg(long, conflicts_with = "table")]
    create: Option<String>,
    #[arg(long)]
    table: Option<String>,
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

fn directory(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    for segment in relative.split('/') {
        if segment.is_empty()
            || !segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(invalid("Use a project-relative tenant directory"));
        }
        path.push(segment);
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_dir() => {
                return Err(invalid("Expected a directory without symlinks"));
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir(&path)?,
            Err(e) => return Err(e),
        }
    }
    Ok(path)
}

fn write(path: &Path, body: &str) -> io::Result<()> {
    let mut file = fs::File::create_new(path)?;
    if let Err(error) = file.write_all(body.as_bytes()) {
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

impl MakeMigration {
    fn generate(&self, root: &Path, relative: &str) -> io::Result<PathBuf> {
        if !relative.starts_with("database/") || relative == "database/migrations" {
            return Err(invalid(
                "Choose a separate tenant directory under database/",
            ));
        }
        let valid =
            |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        let name = self.name.snake();
        if !valid(&self.name) || !valid(&name) {
            return Err(invalid(
                "Use a migration name with letters, digits and underscores",
            ));
        }
        let stem = name.strip_suffix("_table").unwrap_or(&name);
        let (create, table) = if let Some(t) = self.create.as_deref() {
            (true, Some(t))
        } else if let Some(t) = self.table.as_deref() {
            (false, Some(t))
        } else if let Some(t) = stem.strip_prefix("create_") {
            (true, Some(t))
        } else {
            (
                false,
                ["_to_", "_from_", "_in_"]
                    .iter()
                    .filter_map(|s| stem.rsplit_once(s))
                    .max_by_key(|(prefix, _)| prefix.len())
                    .map(|(_, table)| table),
            )
        };
        if table.is_some_and(|t| !valid(t)) {
            return Err(invalid("Invalid table name"));
        }
        let body = match table {
            Some(t) if create => format!(
                "tx.schema().create({t:?}, |table| {{ table.id(); table.timestamps(); }}).await"
            ),
            Some(t) => format!("tx.schema().alter({t:?}, |_table| {{}}).await"),
            None => "Ok(())".to_owned(),
        };
        let model = if self.model {
            let table =
                table.ok_or_else(|| invalid("Use --create or --table to identify the model"))?;
            let kind = table.singular().studly();
            if !kind.starts_with(|c: char| c.is_ascii_alphabetic()) || kind == "Self" {
                return Err(invalid("Invalid model identifier"));
            }
            let file = directory(root, "src/models")?.join(format!("{}.rs", kind.snake()));
            let stub = format!(
                "use laravel::model::model;\nuse laravel::time::Timestamp;\n\n#[model(table = {table:?})]\npub struct {kind} {{\n    pub id: u64,\n    pub created_at: Timestamp,\n    pub updated_at: Timestamp,\n}}\n"
            );
            Some((file, stub))
        } else {
            None
        };
        let folder = directory(root, relative)?;
        let filename = format!("{name}.rs");
        for entry in fs::read_dir(&folder)? {
            let existing = entry?.file_name();
            let existing = existing.to_string_lossy();
            let mut parts = existing.splitn(5, '_');
            let is_timestamped = [4, 2, 2, 6].into_iter().all(|width| {
                parts.next().is_some_and(|part| {
                    part.len() == width && part.bytes().all(|byte| byte.is_ascii_digit())
                })
            });
            if is_timestamped && parts.next() == Some(filename.as_str()) {
                return Err(invalid("A migration with that name already exists"));
            }
        }
        let path = folder.join(format!(
            "{}_{filename}",
            laravel::now().strftime("%Y_%m_%d_%H%M%S")
        ));
        let param = if table.is_some() { "tx" } else { "_tx" };
        write(
            &path,
            &format!(
                "use laravel::db::Transaction;\n\npub async fn migrate({param}: &mut Transaction<'_>) -> laravel::Result<()> {{\n    {body}\n}}\n"
            ),
        )?;
        if let Some((file, stub)) = model
            && let Err(error) = write(&file, &stub)
        {
            fs::remove_file(&path)?;
            return Err(error);
        }
        Ok(path)
    }
}

#[laravel::console::command]
impl MakeMigration {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let config = laravel::config();
        let tenancy = config
            .get::<super::TenancyConfig>()
            .ok_or_else(|| invalid("Load TenancyConfig before generating tenant migrations"))?;
        let path = self.generate(&config.app.base_path, &tenancy.tenant_migrations_path)?;
        console.success(format!("Created {}", path.display()));
        if self.model {
            console.info("Register the new model in src/models/mod.rs.");
            console.info("Load tenant records through TenantConnection::load_model.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[tokio::test]
    async fn tenant_stubs_respect_model_choice_and_collisions() -> io::Result<()> {
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .create()
            .scope(async || check_stubs())
            .await
    }

    fn check_stubs() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let generate =
            |args: &[&str]| MakeMigration::parse_from(args).generate(root, "database/schools");
        let path = generate(&["make", "create_students_table", "--model"])?;
        assert!(fs::read_to_string(path)?.contains(".create(\"students\""));
        let model = root.join("src/models/student.rs");
        let stub = fs::read_to_string(&model)?;
        assert!(stub.contains("struct Student"));
        assert!(stub.contains("#[model(table = \"students\")]"));
        fs::write(&model, "// custom")?;
        assert!(generate(&["make", "add_age_to_students_table", "--model"]).is_err());
        assert_eq!(fs::read_to_string(model)?, "// custom");
        let path = generate(&["make", "add_age_to_students_table"])?;
        assert!(fs::read_to_string(path)?.contains(".alter(\"students\""));
        assert!(generate(&["make", "create_students_table"]).is_err());
        generate(&["make", "archive_audit_log"])?;
        generate(&["make", "audit_log", "--create", "audit_log", "--model"])?;
        assert!(generate(&["make", "../escape"]).is_err());
        assert!(!root.join("database/migrations").exists());
        Ok(())
    }
}
