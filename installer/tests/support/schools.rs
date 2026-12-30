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
use rust_tenancy_lab::{
    Authority, TenantId,
    durable::{
        DurableAuthority,
        console::{CommandOutput, FleetConsole, Operator},
    },
    persistent_registry::{SqliteRegistry, TenantMetadata, fleet::*},
    provider::{
        CentralTenancy, ConfiguredTenantConnection, Facility, RunPermission, Selection,
        TenancyConfig,
    },
    resources::Disk,
    run_central,
};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, pin::Pin, sync::Arc, time::Duration};

laravel::db::migrations!(fn tenant_files = "database/migrations/tenant");

const A: &str = "00000000-0000-4000-8000-000000000001";
const B: &str = "00000000-0000-4000-8000-000000000002";
const UID: u32 = 0; // Replaced by the fixture owner at scaffold time.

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

use rust_tenancy_lab::provider::DatabaseAdapter;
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
    config.database.default = "central".into();
    config.database.add_connection("central", central);
    config.set(CentralTenancy {
        connection: None,
        install_uids: vec![UID],
    });
    tenancy
        .extensions
        .push(Selection::new(Facility::Fleet, "schools"));
    #[cfg(not(feature = "servers"))]
    {
        tenancy.reports.tenants = vec![(A.into(), file(A)), (B.into(), file(B))];
    }
    tenancy.reports.permissions = vec![RunPermission::new::<Report>(UID, A, &[])];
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
            "migrate" => tenant == Some(&id(A)) && (args.is_empty() || args == ["--preview"]),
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

async fn pool(registry: Arc<SqliteRegistry>) -> Result<Pool<SqliteFiles<Schools>>> {
    let disk = Disk::new(registry.clone(), &root().join("disk"), "private", "tenant")?;
    let backend = SqliteFiles::new(registry.clone(), &root().join("db"), "v1", Schools)?;
    let config = PoolConfig {
        name: "schools".into(),
        plan: "basic".into(),
        region: "gh".into(),
        minimum: 1,
        target: 2,
        concurrency: 1,
        lifetime: Duration::from_secs(3600),
        fallback: Fallback::Provision,
        defaults: TenantMetadata::default(),
    };
    Pool::open(registry, config, backend, Arc::new(disk)).await
}

pub async fn operations() -> Result<FleetConsole> {
    let issuer = Authority::new();
    issuer.activate(&id(A))?;
    issuer.activate(&id(B))?;
    run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::open_sqlite(&issuer.verifier(), root().join("registry.sqlite")).await?,
        );
        let fleet = FleetConsole::new(
            DurableAuthority::new(issuer.clone(), registry.clone())?,
            Arc::new(Schools),
        );
        #[cfg(feature = "servers")]
        {
            servers::operations(registry, fleet)
        }
        #[cfg(not(feature = "servers"))]
        {
            Ok(fleet.with_lifecycle(
                Arc::new(pool(registry).await?),
                tenant_files(),
                vec![],
                vec![],
            ))
        }
    })
    .await?
}

#[cfg(test)]
#[tokio::test]
async fn prepare_schools() -> Result<()> {
    let issuer = Authority::new();
    run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(&issuer.verifier(), root().join("registry.sqlite"))
                .await?,
        );
        #[cfg(not(feature = "servers"))]
        registry.install_lifecycle().await?;
        #[cfg(feature = "servers")]
        {
            servers::prepare(registry).await?;
        }
        #[cfg(not(feature = "servers"))]
        {
            let pool = pool(registry).await?;
            for (name, value) in [("a", A), ("b", B)] {
                let signup = Registration {
                    request_id: format!("signup-{name}"),
                    external: name.into(),
                    domain: None,
                    metadata: TenantMetadata::default(),
                };
                assert!(matches!(
                    pool.create_with_id(&signup, &id(value)).await?,
                    Claim::Active(_)
                ));
            }
        }
        Ok(())
    })
    .await?
}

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
    db.close().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn verify_schools() -> Result<()> {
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
        assert_eq!(db.schema().has_table("tenancy_fields").await?, central);
        assert_eq!(db.schema().has_table("central_only").await?, central);
        assert_eq!(
            db.schema().has_table("migrations").await?,
            central || migrated
        );
        if migrated {
            assert_eq!(
                db.query("SELECT COUNT(*) FROM migrations")
                    .scalar::<i64>()
                    .await?,
                Some(1)
            );
        }
        if central && db.schema().has_table("tenancy_meta").await? {
            assert_eq!(
                db.query("SELECT COUNT(*) FROM tenancy_meta")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
        }
        db.close().await;
    }
    Ok(())
}
