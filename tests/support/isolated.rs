//! Fresh synthetic registry, issuer and tenant per test. TempDir owns cleanup.
use rust_tenancy_lab::{
    Authority,
    durable::{DurableAuthority, DurableTenantGrant},
    persistent_registry::{RegistryRecord, SqliteRegistry, TenantMetadata},
    run_central,
};
use std::sync::Arc;

pub struct Isolated {
    pub issuer: Authority,
    pub registry: Arc<SqliteRegistry>,
    pub record: RegistryRecord,
    pub directory: tempfile::TempDir,
}
impl Isolated {
    pub async fn new() -> laravel::Result<Self> {
        let directory = tempfile::Builder::new().prefix("tenancy-test-").tempdir()?;
        let issuer = Authority::new();
        let id = "private-school-marker".parse()?;
        issuer.activate(&id)?;
        let (registry, record) = run_central(issuer.grant_central()?, async {
            let registry = SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                directory.path().join("central.sqlite"),
            )
            .await?;
            let record = registry.create(&id, &TenantMetadata::default()).await?;
            Ok::<_, laravel::Error>((Arc::new(registry), record))
        })
        .await??;
        Ok(Self {
            issuer,
            registry,
            record,
            directory,
        })
    }

    pub async fn grant(&self) -> laravel::Result<DurableTenantGrant> {
        let policy = DurableAuthority::new(self.issuer.clone(), self.registry.clone())?;
        run_central(self.issuer.grant_central()?, async {
            policy
                .authorize(policy.observe(self.record.tenant_id()).await?)
                .map_err(Into::into)
        })
        .await?
    }
}
