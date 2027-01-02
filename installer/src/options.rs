//! Static discovery only. Never boot the host or print connection values.
use crate::{checked_path, read, wizard::Wizard};
use laravel::console::clap::{self, Args, Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    version,
    about = "Configure tenancy in a Laravel Rust application",
    after_help = "Run stero-tenancy list in a trusted Laravel project to discover app commands. Use tenancy:install --app for protected registry installation."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Action,
}
#[derive(Subcommand)]
pub enum Action {
    #[command(name = "tenancy:install")]
    Install(Box<Install>),
    #[command(name = "tenancy:skills")]
    Skills(Skills),
}
#[derive(Parser)]
#[command(name = "tenancy:install")]
pub struct Install {
    #[arg(default_value = ".")]
    pub root: PathBuf,
    #[arg(long, conflicts_with = "guided")]
    pub quick: bool,
    #[arg(long,conflicts_with_all=["non_interactive","yes"])]
    pub guided: bool,
    #[arg(long)]
    pub non_interactive: bool,
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub yes: bool,
    #[command(flatten)]
    pub choices: Choices,
    /// Publish extra central migrations without changing service configuration.
    #[arg(long, value_delimiter = ',', value_parser = ["queue", "sync"])]
    pub publish_migrations: Vec<String>,
    /// Add a custom skill from name=src/file.rs (repeatable)
    #[arg(long)]
    pub extension: Vec<String>,
}
#[derive(Args)]
pub struct Skills {
    #[arg(default_value = ".")]
    pub root: PathBuf,
    #[arg(long,conflicts_with_all=["update","check","dry_run"])]
    pub list: bool,
    #[arg(long, conflicts_with = "check")]
    pub update: bool,
    #[arg(long)]
    pub check: bool,
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub agents: Option<String>,
    /// Register name=src/file.rs (repeatable)
    #[arg(long)]
    pub extension: Vec<String>,
}
#[derive(Args, Clone, Default, PartialEq, Serialize)]
pub struct Choices {
    /// Central engine if detection is inconclusive (sqlite, postgres, mysql, mariadb)
    #[arg(long)]
    pub driver: Option<String>,
    /// dedicated or schema (PostgreSQL only)
    #[arg(long)]
    pub isolation: Option<String>,
    /// uuid-v7, uuid-v4, ulid, string, hex, integer, assigned, custom
    #[arg(long)]
    pub id: Option<String>,
    /// text, uuid, ulid, signed or unsigned for assigned or factory keys
    #[arg(long)]
    pub key: Option<String>,
    /// Application-owned prefix for the custom example
    #[arg(long)]
    pub prefix: Option<String>,
    /// Rust type name for the example
    #[arg(long)]
    pub generator_name: Option<String>,
    /// Existing crate:: factory returning Arc<dyn TenantIdGenerator + Send + Sync>
    #[arg(long)]
    pub factory: Option<String>,
    /// either, subdomain, domain, path, header, query, advanced or later
    #[arg(long)]
    pub identification: Option<String>,
    /// Central DNS hostname
    #[arg(long)]
    pub central: Option<String>,
    /// Base for tenant subdomains
    #[arg(long)]
    pub base_domain: Option<String>,
    /// Dedicated host for path, header and query identification
    #[arg(long)]
    pub entry: Option<String>,
    /// Reserved subdomains, comma-separated
    #[arg(long)]
    pub reserved: Option<String>,
    /// Tenant URL path prefix
    #[arg(long)]
    pub path_prefix: Option<String>,
    /// Request header name
    #[arg(long)]
    pub header: Option<String>,
    /// Request query parameter
    #[arg(long)]
    pub query: Option<String>,
    /// Lookup column (native authority supports id)
    #[arg(long)]
    pub column: Option<String>,
    /// Comma-separated tenant services replacing detected defaults, or none
    #[arg(long)]
    pub services: Option<String>,
    /// background, immediate or manual
    #[arg(long)]
    pub provisioning: Option<String>,
    /// retire, retention or application
    #[arg(long)]
    pub deletion: Option<String>,
    /// codex, claude, cursor, copilot, other (comma-separated), or none
    #[arg(long)]
    pub agents: Option<String>,
    /// Existing tenant model path under crate::
    #[arg(long)]
    pub tenant_model: Option<String>,
    /// Existing domain model path under crate::
    #[arg(long)]
    pub domain_model: Option<String>,
    /// Bytes for hex, characters for custom or string
    #[arg(long)]
    pub length: Option<usize>,
    /// Positive retention period in days
    #[arg(long)]
    pub retention_days: Option<u32>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub driver: String,
    pub isolation: String,
    pub id: String,
    pub key: String,
    pub prefix: String,
    pub generator_name: String,
    pub factory: String,
    pub identification: String,
    pub central: String,
    pub base_domain: String,
    pub entry: String,
    pub reserved: String,
    pub path_prefix: String,
    pub header: String,
    pub query: String,
    pub column: String,
    pub services: String,
    pub provisioning: String,
    pub deletion: String,
    pub agents: String,
    pub tenant_model: String,
    pub domain_model: String,
    pub length: usize,
    pub retention_days: u32,
}
pub fn fail(s: &str) -> io::Error {
    io::Error::other(s.to_owned())
}
pub fn has(s: &str, k: &str) -> bool {
    s.split(',').any(|v| v == k)
}
pub fn valid_list(s: &str, set: &[&str]) -> bool {
    s == "none" || s.split(',').all(|k| set.contains(&k))
}
pub const AGENTS: &[&str] = &["codex", "claude", "cursor", "copilot", "other"];
const DRIVERS: &[&str] = &["sqlite", "postgres", "mysql", "mariadb"];
const SERVICES: &[&str] = &[
    "cache",
    "filesystem",
    "sessions",
    "queue",
    "redis",
    "authentication",
    "mail",
    "broadcasting",
    "search",
    "preferences",
    "monitoring",
    "sync",
    "impersonation",
    "features",
    "media",
    "tokens",
];
const IDS: &[&str] = &[
    "uuid-v7", "uuid-v4", "ulid", "integer", "string", "hex", "assigned", "custom",
];
const KEYS: &[&str] = &["text", "uuid", "ulid", "signed", "unsigned"];
const ROUTES: &[&str] = &[
    "either",
    "subdomain",
    "domain",
    "path",
    "header",
    "query",
    "advanced",
    "later",
];
const PROVISION: &[&str] = &["background", "immediate", "manual"];
const DELETE: &[&str] = &["retire", "retention", "application"];
fn engine(value: &str) -> Option<&'static str> {
    match value.split(':').next()?.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" | "pgsql" => Some("postgres"),
        "mysql" => Some("mysql"),
        "mariadb" => Some("mariadb"),
        "sqlite" => Some("sqlite"),
        _ => None,
    }
}
fn host(v: &str) -> bool {
    v.len() <= 253
        && v.contains('.')
        && v.split('.').all(|s| {
            !s.is_empty()
                && s.len() <= 63
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        && v.rsplit('.')
            .next()
            .unwrap()
            .bytes()
            .any(|c| c.is_ascii_alphabetic())
}
pub fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn rust_path(s: &str) -> bool {
    s.starts_with("crate::") && s.split("::").all(token) && syn::parse_str::<syn::Path>(s).is_ok()
}
pub struct Discovery {
    pub tenant_path: String,
    pub copy_auth: bool,
    pub driver: Option<&'static str>,
    central: String,
    pub services: String,
    agents: String,
    existing_models: bool,
}
impl Discovery {
    pub fn inspect(root: &Path) -> io::Result<Self> {
        let dotenv = read(root, ".env")?.unwrap_or_default();
        let mut vars = BTreeMap::new();
        let dotenv = dotenv.strip_prefix('\u{feff}').unwrap_or(&dotenv);
        for assignment in dotenvy::from_read_iter(dotenv.as_bytes()) {
            let (key, value) = assignment.map_err(|_| fail("Cannot parse application .env"))?;
            vars.entry(key).or_insert(value);
        }
        let var = |k: &str| {
            std::env::var(k)
                .ok()
                .or_else(|| vars.get(k).cloned())
                .filter(|v| !v.is_empty())
        };
        let tenant_path =
            var("TENANCY_MIGRATIONS_PATH").unwrap_or_else(|| "database/migrations/tenant".into());
        if !tenant_path.starts_with("database/")
            || tenant_path == "database/migrations"
            || super::RESERVED_MIGRATION_DIRS
                .iter()
                .any(|dir| Path::new(&tenant_path).starts_with(dir))
            || tenant_path.split('/').any(|part| {
                part.is_empty()
                    || !part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            })
        {
            return Err(fail(
                "TENANCY_MIGRATIONS_PATH must be a separate directory under database/",
            ));
        }
        let copy_auth = match var("TENANCY_COPY_AUTH").as_deref() {
            None | Some("true" | "1") => true,
            Some("false" | "0") => false,
            _ => return Err(fail("TENANCY_COPY_AUTH must be true or false")),
        };
        let named = var("DB_CONNECTION").as_deref().and_then(engine);
        let url = var("DATABASE_URL");
        let actual = url.as_deref().and_then(engine);
        if url.is_some() && actual.is_none() {
            return Err(fail("Unsupported DATABASE_URL. Check the central engine."));
        }
        if named.is_some() && actual.is_some() && named != actual {
            return Err(fail("DB_CONNECTION and DATABASE_URL disagree"));
        }
        if actual == Some("sqlite")
            && let Some((_, path)) = url.as_deref().and_then(|u| u.split_once(':'))
            && !Path::new(path.strip_prefix("//").unwrap_or(path)).is_absolute()
        {
            eprintln!("Use an absolute SQLite file URL in Laravel before boot.")
        }
        let central = var("APP_URL")
            .and_then(|u| {
                let h = u
                    .split_once("://")?
                    .1
                    .split(['/', ':', '?', '#'])
                    .next()?
                    .to_ascii_lowercase();
                (host(&h) && !u.contains('@')).then_some(h)
            })
            .unwrap_or_default();
        let mut services = vec![];
        for (k, label, path) in [
            ("CACHE_STORE", "cache", "cache"),
            ("FILESYSTEM_DISK", "filesystem", "filesystems"),
            ("SESSION_DRIVER", "sessions", "session"),
            ("QUEUE_CONNECTION", "queue", "queue"),
        ] {
            let v = var(k).or_else(|| (k == "CACHE_STORE").then(|| var("CACHE_DRIVER")).flatten());
            if v.as_deref()
                .map(|s| !matches!(s, "sync" | "none" | "false" | "null" | "disabled"))
                .unwrap_or(checked_path(root, &format!("src/config/{path}.rs"), false)?.1)
            {
                services.push(label)
            }
        }
        let mut agents = vec![];
        for (agent, path, dir) in [
            ("codex", "AGENTS.md", false),
            ("codex", ".codex", true),
            ("claude", "CLAUDE.md", false),
            ("claude", ".claude", true),
            ("other", ".agents", true),
            ("cursor", ".cursor", true),
            ("copilot", ".github/copilot-instructions.md", false),
        ] {
            if checked_path(root, path, dir)?.1 && !agents.contains(&agent) {
                agents.push(agent)
            }
        }
        if agents.is_empty() {
            agents.push("other")
        }
        Ok(Self {
            tenant_path,
            copy_auth,
            driver: actual.or(named),
            central,
            services: if services.is_empty() {
                "none".into()
            } else {
                services.join(",")
            },
            agents: agents.join(","),
            existing_models: checked_path(root, "src/models/tenant.rs", false)?.1
                || checked_path(root, "src/models/domain.rs", false)?.1,
        })
    }
}

impl Choices {
    pub async fn resolve(
        &self,
        d: &Discovery,
        guided: bool,
        interactive: bool,
        wizard: &mut Wizard<'_>,
    ) -> io::Result<Plan> {
        let pick = async |wizard: &mut Wizard<'_>,
                          question: &str,
                          field: &Option<String>,
                          values: &[&str],
                          labels: &[&str],
                          default: usize|
               -> io::Result<String> {
            if let Some(v) = field {
                return Ok(v.clone());
            }
            let index = if guided {
                wizard.choose(question, labels, default).await?
            } else {
                default
            };
            Ok(values[index].into())
        };
        let input = async |wizard: &mut Wizard<'_>,
                           question: &str,
                           field: &Option<String>,
                           default: &str,
                           active: bool|
               -> io::Result<String> {
            if let Some(v) = field {
                return Ok(v.clone());
            }
            if guided && active {
                wizard.input(question, default).await
            } else {
                Ok(default.into())
            }
        };
        if let (Some(a), Some(b)) = (d.driver, &self.driver)
            && a != b
        {
            return Err(fail(
                "The selected driver conflicts with Laravel's central driver",
            ));
        }
        if guided {
            wizard.section("Database and isolation");
        }
        let driver = match d.driver.map(str::to_owned).or(self.driver.clone()) {
            Some(s) => s,
            None if interactive => DRIVERS[wizard
                .choose(
                    "Central engine could not be determined. Which does Laravel use?",
                    DRIVERS,
                    0,
                )
                .await?]
                .into(),
            None => return Err(fail("Set DB_CONNECTION or supply --driver")),
        };
        let isolation = if driver == "postgres" {
            pick(
                wizard,
                "PostgreSQL isolation",
                &self.isolation,
                &["dedicated", "schema"],
                &[
                    "Dedicated database per tenant (recommended)",
                    "Separate schema per tenant",
                ],
                0,
            )
            .await?
        } else {
            self.isolation.clone().unwrap_or("dedicated".into())
        };
        if guided {
            wizard.section("Tenant identity and models");
        }
        let id = pick(
            wizard,
            "Tenant ID generation",
            &self.id,
            IDS,
            &[
                "UUID v7 (recommended)",
                "UUID v4",
                "ULID",
                "Random integer",
                "Random string",
                "Random hex",
                "Application assigned",
                "Custom generator",
            ],
            0,
        )
        .await?;
        let example = id == "custom"
            && self.factory.is_none()
            && (!guided
                || wizard
                    .choose(
                        "Custom generator",
                        &["Generate an example", "Use my existing factory"],
                        0,
                    )
                    .await?
                    == 0);
        let factory = input(
            wizard,
            "Factory returning an Arc",
            &self.factory,
            "",
            id == "custom" && !example,
        )
        .await?;
        let prefix = input(wizard, "ID prefix", &self.prefix, "TEN-", example).await?;
        let generator_name = input(
            wizard,
            "Generator type",
            &self.generator_name,
            "TenantIdGenerator",
            example,
        )
        .await?;
        let length = match self.length {
            Some(n) => n,
            None if example || matches!(id.as_str(), "string" | "hex") => input(
                wizard,
                if id == "hex" {
                    "Random bytes"
                } else {
                    "Random characters"
                },
                &None,
                if example {
                    "12"
                } else if id == "hex" {
                    "16"
                } else {
                    "32"
                },
                true,
            )
            .await?
            .parse()
            .map_err(|_| fail("Invalid length"))?,
            None => 0,
        };
        let key = match id.as_str() {
            "uuid-v7" | "uuid-v4" => "uuid".into(),
            "ulid" => "ulid".into(),
            "integer" => "signed".into(),
            "assigned" | "custom" if !example => {
                pick(wizard, "Model key", &self.key, KEYS, KEYS, 0).await?
            }
            _ => "text".into(),
        };
        if self.key.as_ref().is_some_and(|k| k != &key)
            || !example && (self.prefix.is_some() || self.generator_name.is_some())
            || id == "custom" && !example && factory.is_empty()
        {
            return Err(fail("ID options do not match the selected policy"));
        }
        let reuse = guided
            && d.existing_models
            && self.tenant_model.is_none()
            && wizard
                .choose(
                    "Existing models found",
                    &["Keep compatible files", "Bind other application types"],
                    0,
                )
                .await?
                == 1;
        let tenant_model = input(
            wizard,
            "Tenant type",
            &self.tenant_model,
            if reuse { "crate::models::Tenant" } else { "" },
            reuse,
        )
        .await?;
        let domain_model = input(
            wizard,
            "Domain type",
            &self.domain_model,
            if reuse { "crate::models::Domain" } else { "" },
            reuse,
        )
        .await?;
        if guided {
            wizard.section("Tenant routing");
        }
        let identification = pick(
            wizard,
            "Tenant identification",
            &self.identification,
            ROUTES,
            &[
                "Domain or subdomain (recommended)",
                "Subdomain only",
                "Custom domain only",
                "URL path",
                "Request header",
                "Query parameter",
                "Custom resolution",
                "Configure later",
            ],
            0,
        )
        .await?;
        let method = identification.as_str();
        let domains = matches!(method, "either" | "domain" | "subdomain");
        let shared = matches!(method, "path" | "header" | "query");
        let central = input(
            wizard,
            "Central domain",
            &self.central,
            &d.central,
            domains || shared,
        )
        .await?;
        let base_domain = input(
            wizard,
            "Tenant base domain",
            &self.base_domain,
            &central,
            domains && method != "domain",
        )
        .await?;
        let reserved = input(
            wizard,
            "Reserved subdomains",
            &self.reserved,
            "www,admin,api,mail",
            domains,
        )
        .await?;
        let entry = input(
            wizard,
            "Separate entry host",
            &self.entry,
            &if central.is_empty() {
                String::new()
            } else {
                format!("app.{central}")
            },
            shared,
        )
        .await?;
        let header = input(
            wizard,
            "Request header",
            &self.header,
            "x-tenant",
            method == "header",
        )
        .await?
        .to_lowercase();
        let query = input(
            wizard,
            "Query parameter",
            &self.query,
            "tenant",
            method == "query",
        )
        .await?;
        let column = input(wizard, "Lookup column", &self.column, "id", shared).await?;
        let path_prefix = input(
            wizard,
            "Path prefix",
            &self.path_prefix,
            "schools",
            method == "path",
        )
        .await?;
        if guided {
            wizard.section("Services and lifecycle");
        }
        let services = if guided
            && self.services.is_none()
            && wizard
                .choose(
                    "Tenant-aware services",
                    &["Keep detected services", "Customize or opt out"],
                    0,
                )
                .await?
                == 1
        {
            wizard
                .multi("Choose services", SERVICES, &d.services)
                .await?
        } else {
            self.services.clone().unwrap_or(d.services.clone())
        };
        let provisioning = pick(
            wizard,
            "How should new tenants be provisioned?",
            &self.provisioning,
            PROVISION,
            &[
                "Queue in background",
                "Provision immediately",
                "Wait for manual provisioning",
            ],
            usize::from(!has(&services, "queue")),
        )
        .await?;
        let deletion = pick(
            wizard,
            "What happens when a tenant is deleted?",
            &self.deletion,
            DELETE,
            &[
                "Retire and preserve data",
                "Retire and schedule a retention review",
                "Use application handler",
            ],
            0,
        )
        .await?;
        let retention_days = match self.retention_days {
            Some(n) => n,
            None if deletion == "retention" => input(wizard, "Retention days", &None, "30", true)
                .await?
                .parse()
                .map_err(|_| fail("Invalid retention"))?,
            None => 0,
        };
        let agents = if let Some(a) = &self.agents {
            a.clone()
        } else if !guided {
            d.agents.clone()
        } else if wizard
            .choose(
                "Generate offline AI skills?",
                &["Yes", "Configure later"],
                0,
            )
            .await?
            == 0
        {
            wizard.multi("Coding assistants", AGENTS, &d.agents).await?
        } else {
            "none".into()
        };
        let p = Plan {
            driver,
            isolation,
            id,
            key,
            prefix,
            generator_name,
            factory,
            identification,
            central,
            base_domain,
            entry,
            reserved,
            path_prefix,
            header,
            query,
            column,
            services,
            provisioning,
            deletion,
            agents,
            tenant_model,
            domain_model,
            length,
            retention_days,
        };
        p.validate()?;
        Ok(p)
    }
}
impl Plan {
    pub fn validate(&self) -> io::Result<()> {
        if !DRIVERS.contains(&self.driver.as_str())
            || !(self.isolation == "dedicated"
                || self.driver == "postgres" && self.isolation == "schema")
        {
            return Err(fail("Use dedicated storage, or schema with PostgreSQL"));
        }
        let valid_length = match self.id.as_str() {
            "hex" => (1..=128).contains(&self.length),
            "string" => (1..=256).contains(&self.length),
            "custom" if self.factory.is_empty() => {
                self.length > 0 && self.length <= 256 - self.prefix.len().min(256)
            }
            _ => self.length == 0,
        };
        if !IDS.contains(&self.id.as_str())
            || !KEYS.contains(&self.key.as_str())
            || !valid_length
            || !token(&self.prefix)
            || !token(&self.generator_name)
            || syn::parse_str::<syn::Ident>(&self.generator_name).is_err()
            || !self.factory.is_empty() && (self.id != "custom" || !rust_path(&self.factory))
        {
            return Err(fail("Invalid ID policy, length, prefix or generator"));
        }
        if (!self.tenant_model.is_empty() || !self.domain_model.is_empty())
            && !(rust_path(&self.tenant_model) && rust_path(&self.domain_model))
        {
            return Err(fail("Supply both model types under crate::"));
        }
        if !ROUTES.contains(&self.identification.as_str())
            || [&self.central, &self.base_domain, &self.entry]
                .iter()
                .any(|s| !s.is_empty() && !host(s))
            || !self.entry.is_empty() && self.entry == self.central
            || self
                .reserved
                .split(',')
                .any(|s| s.contains('.') || !host(&format!("{s}.test")))
            || !token(&self.path_prefix)
            || !token(&self.header)
            || !self.header.starts_with("x-")
            || self.header.starts_with("x-forwarded-")
            || self.header.contains('_')
            || matches!(
                self.header.as_str(),
                "x-account" | "x-original-host" | "x-original-url" | "x-rewrite-url"
            )
            || self.header.len() < 3
            || [&self.query, &self.column]
                .iter()
                .any(|v| !token(v) || v.contains('-') || !v.as_bytes()[0].is_ascii_alphabetic())
        {
            return Err(fail("Invalid hostname, route or lookup settings"));
        }
        if !valid_list(&self.services, SERVICES)
            || !valid_list(&self.agents, AGENTS)
            || !PROVISION.contains(&self.provisioning.as_str())
            || !DELETE.contains(&self.deletion.as_str())
            || (self.deletion == "retention") != (self.retention_days > 0)
            || self.provisioning == "background" && !has(&self.services, "queue")
        {
            return Err(fail(
                "Background provisioning requires queue. Check services and retention.",
            ));
        }
        Ok(())
    }
}
