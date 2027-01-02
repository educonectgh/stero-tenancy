//! Disposable application policy for the scaffold exercises.
use laravel::{
    Result,
    config::{
        Config,
        database::{ConnectionConfig, Database, SqliteOptions},
    },
    console::{Console, clap},
    container::Inject,
    db::{DatabaseManager, Transaction},
    str::Uuid,
};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, pin::Pin, sync::Arc};
use stero_tenancy::{
    TenancyManager, TenantId,
    durable::console::{CommandOutput, Operator},
    persistent_registry::{TenantMetadata, fleet::*},
    provider::{ConfiguredTenantConnection, Facility, RunPermission, Selection, TenancyConfig},
};

laravel::db::migrations!(fn tenant_files = "database/migrations/tenant");

const A: &str = "00000000-0000-4000-8000-000000000001";
const B: &str = "00000000-0000-4000-8000-000000000002";
const UID: u32 = 0; // Replaced by the fixture owner at scaffold time.

pub fn service_inputs() -> Result<stero_tenancy::provider::ServiceInputs> {
    use laravel::crypt::{Cipher, Encrypter};
    use stero_tenancy::{
        provider::{QueueInputs, ServiceInputs},
        queue::{JobScope, QueueKeys},
    };
    let transport = root().join("installed.sqlite");
    Ok(ServiceInputs {
        disk: Some(root().join("disk")),
        session: Some((
            Encrypter::new([3; 32], Cipher::Aes256Gcm)?,
            std::time::Duration::from_secs(90),
        )),
        queue: Some(QueueInputs {
            keys: QueueKeys::new(
                "fixture".into(),
                Encrypter::new([4; 32], Cipher::Aes256Gcm)?,
            )?,
            transport,
            register: |q| q.register("installed", JobScope::Tenant, |_| async { Ok(()) }),
        }),
    })
}

fn root() -> PathBuf {
    std::env::current_dir().unwrap().join("private")
}

fn id(value: &str) -> TenantId {
    TenantId::parse_key::<Uuid>(value).unwrap()
}

fn file(value: &str) -> PathBuf {
    let digest = Sha256::digest(id(value).canonical_bytes());
    let hash: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    root().join("db").join(format!("{hash}.sqlite"))
}

fn sqlite(path: PathBuf) -> ConnectionConfig {
    ConnectionConfig::sqlite(SqliteOptions::new().filename(path).create_if_missing(false))
}

use stero_tenancy::provider::DatabaseAdapter;
#[cfg(feature = "servers")]
#[path = "servers.rs"]
mod servers;
#[cfg(feature = "servers")]
pub use servers::adapter;
#[cfg(not(feature = "servers"))]
pub fn adapter() -> DatabaseAdapter {
    DatabaseAdapter::Sqlite
}

pub fn configure(config: &mut Config, tenancy: &mut TenancyConfig) {
    #[cfg(feature = "servers")]
    let central = servers::configure(tenancy);
    #[cfg(not(feature = "servers"))]
    let central = sqlite(root().join("central.sqlite"));
    tenancy.protection_directory = root().join("protection");
    #[cfg(feature = "servers")]
    servers::writer(&mut config.database, tenancy);
    config.database.default = "central".into();
    config.database.add_connection("central", central);
    tenancy.installation.install_uids = vec![UID];
    tenancy
        .extensions
        .push(Selection::new(Facility::Fleet, "schools"));
    #[cfg(not(feature = "servers"))]
    if file(A).exists() && file(B).exists() {
        tenancy.reports.tenants = vec![(A.into(), file(A)), (B.into(), file(B))];
    }
    if !tenancy.reports.servers.is_empty() || !tenancy.reports.tenants.is_empty() {
        tenancy.reports.permissions = vec![RunPermission::new::<Report>(UID, A, &[])];
    }
}

#[derive(laravel::db::FromRow)]
struct Record {
    marker: String,
}

#[derive(clap::Parser)]
#[command(name = "school:report")]
struct Report;

#[laravel::console::command]
impl Report {
    async fn handle(
        self,
        db: Inject<ConfiguredTenantConnection>,
        console: &mut Console,
    ) -> Result<()> {
        // The published provider should already have registered the cache.
        if laravel::config()
            .section::<TenancyConfig>()
            .enabled(Facility::Cache)
        {
            let cache = laravel::resolve::<stero_tenancy::resources::Store>()
                .await?
                .cache();
            assert!(cache.get("report").await?.is_none());
            cache
                .put(
                    "report",
                    "fixture",
                    None,
                    std::time::Duration::from_secs(60),
                )
                .await?;
        }
        let row = db.find::<Record>("records", 1).await?.unwrap();
        console.line(row.marker);
        Ok(())
    }
}

struct Schools;

impl Operator for Schools {
    fn permit(&self, name: &str, args: &[String], tenant: Option<&TenantId>) -> bool {
        if rustix::process::getuid().as_raw() != UID
            || rustix::process::getuid() != rustix::process::geteuid()
        {
            return false;
        }
        match name {
            "list" => args == ["active"] && tenant.is_none_or(|t| t == &id(A) || t == &id(B)),
            "migrate" => {
                let partial_fixture =
                    cfg!(not(feature = "servers")) && root().join("partial-fixture").is_file();
                (tenant == Some(&id(A)) || (partial_fixture && tenant == Some(&id(B))))
                    && (args.is_empty() || args == ["--preview"])
            }
            _ => false,
        }
    }

    fn invoke(
        &self,
        _: String,
        _: Vec<String>,
    ) -> Pin<Box<dyn Future<Output = Result<CommandOutput>> + Send>> {
        Box::pin(async { Err(std::io::Error::other("unsupported command").into()) })
    }
}

impl SqliteTemplate for Schools {
    async fn seed(&self, _: &mut Transaction<'_>, _: &TenantMetadata) -> Result<()> {
        Ok(())
    }
    async fn personalize(&self, _: &mut Transaction<'_>, _: &TenantMetadata) -> Result<()> {
        Ok(())
    }
}

#[cfg(not(feature = "servers"))]
fn backend(manager: &TenancyManager, _: &TenantId) -> Result<SqliteFiles<Schools>> {
    SqliteFiles::native(manager, &root().join("db"), "v1", Schools)
}
#[cfg(feature = "servers")]
use servers::backend;

async fn targets(
    manager: TenancyManager,
) -> Result<Vec<(stero_tenancy::persistent_registry::RegistryRevision, Uuid)>> {
    manager
        .central(async {
            let mut targets = Vec::new();
            for (index, value) in [A, B].into_iter().enumerate() {
                let record = manager.registry().get(&id(value)).await?.unwrap();
                targets.push((
                    record.revision().clone(),
                    Uuid::from_u128(800 + index as u128),
                ));
            }
            Ok(targets)
        })
        .await
}

pub fn operations(
    provider: stero_tenancy::ConfiguredTenancyProvider,
) -> stero_tenancy::ConfiguredTenancyProvider {
    provider.tenant_migrations(
        "schools",
        Arc::new(Schools),
        targets,
        tenant_files().into(),
        backend,
    )
}

#[cfg(test)]
#[tokio::test]
async fn prepare_schools() -> Result<()> {
    #[cfg(feature = "servers")]
    servers::prepare().await?;
    Ok(())
}

#[cfg(all(test, not(feature = "servers")))]
#[tokio::test]
async fn prepare_partial_fixture() -> Result<()> {
    // Only after the isolation checks, simulate a conflicting table on B.
    let db = DatabaseManager::new(&Database::default(), ".").connect(sqlite(file(B)))?;
    db.query("CREATE TABLE records (id INTEGER PRIMARY KEY)")
        .statement()
        .await?;
    db.close().await;
    std::fs::write(root().join("partial-fixture"), [])?;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn create_schools() -> Result<()> {
    let app = crate::configure().create();
    let config = app.config();
    let settings = config.section::<TenancyConfig>();
    let manager = settings
        .open_registry(&config.database, &std::env::current_dir()?)
        .await?;
    manager
        .central(async {
            for (index, value) in [A, B].into_iter().enumerate() {
                let tenant = id(value);
                let pool = NativePool::open(&manager, backend(&manager, &tenant)?)?;
                let ready = pool
                    .replenish(&tenant, Uuid::from_u128(900 + index as u128))
                    .await?;
                let record = pool.claim(&ready, &TenantMetadata::default()).await?;
                assert_eq!(record.tenant_id(), &tenant);
                manager.refresh(&tenant).await?;
                manager.observe(&tenant).await?;
                manager
                    .registry()
                    .replace_domains(
                        record.revision(),
                        &[if value == A {
                            "first.test"
                        } else {
                            "second.test"
                        }],
                    )
                    .await?;
            }
            Ok(())
        })
        .await
}

#[cfg(test)]
#[path = "application.rs"]
mod application;

#[cfg(test)]
#[path = "models/audit_log.rs"]
mod audit_log;

#[cfg(test)]
#[tokio::test]
async fn after_central_migration() -> Result<()> {
    #[cfg(feature = "servers")]
    let central = servers::databases().into_iter().next().unwrap();
    #[cfg(not(feature = "servers"))]
    let central = sqlite(root().join("central.sqlite"));
    let db = DatabaseManager::new(&Database::default(), ".").connect(central)?;
    assert!(db.schema().has_table("tenancy_meta").await?);
    assert!(!db.schema().has_table("tenancy_fields").await?);
    assert!(!db.schema().has_table("records").await?);
    assert!(!db.schema().has_table("audit_log").await?);
    db.close().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn verify_schools() -> Result<()> {
    use laravel::model::Model;

    assert_eq!(audit_log::AuditLog::META.table, "audit_log");
    #[cfg(not(feature = "servers"))]
    let databases = [
        sqlite(root().join("central.sqlite")),
        sqlite(file(A)),
        sqlite(file(B)),
    ];
    #[cfg(feature = "servers")]
    let databases = servers::databases();
    for (connection, (central, migrated)) in
        databases
            .into_iter()
            .zip([(true, false), (false, true), (false, false)])
    {
        let db = DatabaseManager::new(&Database::default(), ".").connect(connection)?;
        assert_eq!(db.schema().has_table("records").await?, migrated);
        assert_eq!(db.schema().has_table("audit_log").await?, migrated);
        assert!(!db.schema().has_table("tenancy_fields").await?);
        assert_eq!(db.schema().has_table("central_only").await?, central);
        assert_eq!(
            db.schema().has_table("migrations").await?,
            central || migrated
        );
        let scaffold = std::path::Path::new("src/lib.rs").exists();
        if scaffold {
            for table in ["users", "sessions"] {
                assert_eq!(db.schema().has_table(table).await?, central || migrated);
            }
        }
        if migrated {
            assert_eq!(
                db.query("SELECT COUNT(*) FROM migrations")
                    .scalar::<i64>()
                    .await?,
                Some(if scaffold { 4 } else { 2 })
            );
        }
        if central && db.schema().has_table("tenancy_meta").await? {
            assert_eq!(
                db.query("SELECT COUNT(*) FROM tenancy_meta")
                    .scalar::<i64>()
                    .await?,
                Some(1)
            );
        }
        db.close().await;
    }
    Ok(())
}
