use crate::{
    CONFIG, PROVIDER,
    options::{Plan, fail, has},
};
use std::io;
use toml_edit::{DocumentMut, Item};

impl Plan {
    pub fn manifest(&self, src: &str) -> io::Result<String> {
        let mut doc = src
            .parse::<DocumentMut>()
            .map_err(|_| fail("Cannot parse Cargo.toml"))?;
        let dep = doc
            .get_mut("dependencies")
            .and_then(Item::as_table_like_mut)
            .and_then(|deps| deps.get_mut("stero-tenancy"))
            .ok_or_else(|| fail("Missing direct tenancy dependency"))?;
        if let Some(v) = dep.as_str().map(str::to_owned) {
            let mut table = toml_edit::InlineTable::new();
            table.insert("version", v.into());
            *dep = toml_edit::value(table);
        }
        let t = dep
            .as_table_like_mut()
            .ok_or_else(|| fail("Unsupported dependency declaration"))?;
        if t.contains_key("workspace") {
            return Err(fail("Set features on the workspace dependency explicitly"));
        }
        let mut features = match self.driver.as_str() {
            "postgres" => vec!["postgres"],
            "mysql" | "mariadb" => vec!["mysql"],
            _ if t.get("default-features").and_then(Item::as_bool) == Some(false) => vec!["sqlite"],
            _ => vec![],
        };
        if has(&self.services, "redis") {
            features.push("redis")
        }
        if has(&self.services, "queue")
            && self.driver != "sqlite"
            && t.get("default-features").and_then(Item::as_bool) == Some(false)
        {
            features.push("sqlite");
        }
        let mut changed = false;
        for feature in features {
            if !t.contains_key("features") {
                t.insert("features", toml_edit::value(toml_edit::Array::new()));
            }
            let array = t
                .get_mut("features")
                .and_then(Item::as_array_mut)
                .ok_or_else(|| fail("Invalid feature list"))?;
            if !array.iter().any(|v| v.as_str() == Some(feature)) {
                array.push(feature);
                changed = true;
            }
        }
        Ok(if changed { doc.to_string() } else { src.into() })
    }
    pub fn example(&self) -> bool {
        self.id == "custom" && self.factory.is_empty()
    }
    pub fn generator(&self) -> String {
        format!(
            r#"use stero_tenancy::{{TenantId, persistent_registry::{{BuiltinIdGenerator,RegistryError}}}};

pub struct {name};

impl stero_tenancy::persistent_registry::TenantIdGenerator for {name} {{
    fn generate(&self) -> Result<TenantId, RegistryError> {{
        let suffix = stero_tenancy::persistent_registry::TenantIdGenerator::generate(
            &BuiltinIdGenerator::RandomString {{ length: {length} }},
        )?;
        format!("{{}}{{}}", {prefix:?}, suffix.as_str()).parse().map_err(|_| RegistryError::InvalidIdentity)
    }}
}}
"#,
            name = self.generator_name,
            prefix = self.prefix,
            length = self.length
        )
    }
    pub fn render_generation(&self, source: &str, placeholder: &str) -> String {
        let generation = match self.id.as_str() {
            "assigned" => "IdGeneration::ModelAssigned".into(),
            "custom" if self.example() => format!(
                "IdGeneration::Custom(std::sync::Arc::new(generator::{}))",
                self.generator_name
            ),
            "custom" => format!("IdGeneration::Custom({}())", self.factory),
            mode => {
                let builtin = match mode {
                    "uuid-v7" => "UuidV7".into(),
                    "uuid-v4" => "Uuid".into(),
                    "ulid" => "Ulid".into(),
                    "string" => format!("RandomString {{ length: {} }}", self.length),
                    _ => format!("RandomHex {{ bytes: {} }}", self.length),
                };
                format!(
                    "IdGeneration::Builtin(stero_tenancy::persistent_registry::BuiltinIdGenerator::{builtin})"
                )
            }
        };
        let mut src = source.replace(placeholder, &generation);
        if self.example() {
            src.push_str("\n#[path = \"../generators/tenant_id_generator.rs\"]\nmod generator;\n")
        }
        src
    }
    pub fn config(&self) -> String {
        let engine = match self.driver.as_str() {
            "postgres" => "Postgres",
            "mysql" => "MySql",
            "mariadb" => "MariaDb",
            _ => "Sqlite",
        };
        let mut src = CONFIG.replace(
            "DatabaseAdapter::Sqlite",
            &format!("DatabaseAdapter::{engine}"),
        );
        if !self.tenant_model.is_empty() {
            src = src.replace(
                "use super::{tenancy_domain_model::Domain, tenancy_tenant_model::Tenant};",
                &format!(
                    "use {} as Domain;\nuse {} as Tenant;",
                    self.domain_model, self.tenant_model
                ),
            );
            src.push_str("\nuse stero_tenancy::provider::IdGeneration;\n");
            src = self.render_generation(&src, "Tenant::id_generation()");
        }
        let mut policy =
            format!("tenancy.database.central_adapter = Some(DatabaseAdapter::{engine});\n    ");
        if self.isolation == "schema" {
            policy.push_str("tenancy.database.strategy = stero_tenancy::provider::DatabaseStrategy::PostgresSchema;\n    tenancy.extensions.push(stero_tenancy::provider::Selection::new(stero_tenancy::provider::Facility::Database, \"tenant-schema\"));\n    ");
        }
        src = src.replace("let tenancy =", "let mut tenancy =").replace(
            "config.set(tenancy);",
            &format!("{policy}configure_services(config, &mut tenancy);\n    config.set(tenancy);"),
        );
        src.push('\n');
        src.push_str(
            &include_str!("../../templates/setup_config.rs")
                .replace("// INSTALLER_CHOICES", &self.settings()),
        );
        src
    }
    pub fn provider(&self) -> String {
        let provider = "setup::provider(ConfiguredTenancyProvider::default())";
        let expression = if self.isolation == "schema" {
            format!("setup::schema_provider({provider})")
        } else {
            provider.to_owned()
        };
        let mut src = PROVIDER.replace("ConfiguredTenancyProvider::default()", &expression);
        src.push_str("\npub mod setup {\n");
        for line in self.setup().lines() {
            if !line.is_empty() {
                src.push_str("    ");
                src.push_str(line);
            }
            src.push('\n');
        }
        src.push_str("}\n");
        src
    }
    fn settings(&self) -> String {
        let mut choices = String::new();
        for (k, v) in [
            ("CENTRAL", &self.central),
            ("BASE", &self.base_domain),
            ("ENTRY", &self.entry),
            ("METHOD", &self.identification),
            ("HEADER", &self.header),
            ("QUERY", &self.query),
            ("COLUMN", &self.column),
            ("PATH_PREFIX", &self.path_prefix),
        ] {
            choices.push_str(&format!("pub const {k}: &str = {v:?};\n"));
        }
        for (k, v) in [("SERVICES", &self.services), ("RESERVED", &self.reserved)] {
            let values = v
                .split(',')
                .filter(|s| *s != "none" || k == "RESERVED")
                .collect::<Vec<_>>();
            choices.push_str(&format!("pub const {k}: &[&str] = &{values:?};\n"));
        }
        let provisioning = match self.provisioning.as_str() {
            "background" => "Background",
            "manual" => "Manual",
            _ => "Immediate",
        };
        let deletion = match self.deletion.as_str() {
            "application" => "Application".into(),
            "retention" => format!("RetainDays({})", self.retention_days),
            _ => "Retire".into(),
        };
        choices.push_str(&format!("pub const PROVISIONING: Provisioning = Provisioning::{provisioning};\npub const DELETION: Deletion = Deletion::{deletion};"));
        choices
    }
    fn setup(&self) -> String {
        let mut setup = include_str!("../../templates/setup.rs").to_owned();
        if has(&self.services, "queue") {
            setup = setup.replace(
                "    let _ = queue;",
                r#"    if let Some(q) = queue {
        provider = provider
            .queue(
                "tenant", "tenant", q.keys, q.transport,
                |v| Pipeline::new(v.clone(), vec![]), q.register,
            )
            .await?;
    }"#,
            );
        }
        if self.isolation == "schema" {
            setup = setup.replace("    Ok(provider)", "    Ok(schema_provider(provider))");
            setup.push('\n');
            setup.push_str(include_str!("../../templates/schema.rs"));
        }
        setup
    }
}
